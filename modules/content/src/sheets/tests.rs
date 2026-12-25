//! Nhập / xuất file: xuất rồi nhập lại không đổi gì, chạy thử không ghi, lỗi theo dòng, phạm vi nút, công thức, thân bài xấu, `_own`, nhãn
//! AI, tool khớp REST. Chạy trên cả SQLite và PostgreSQL.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{MemoryStorage, TestApp, TestDatabase, tool};
use modules_common::csv;
use serde_json::{Value, json};
use uuid::Uuid;

use super::export::{ENTRY_COLUMNS, TERM_COLUMNS, names};
use super::{cell, parents_first};
use crate::entity::Entry;
use crate::org_tests::made as made_term;
use crate::org_tests::{ALL, Tree, app_with, call, entry, id, made, publish};
use crate::revisions::Revision;
use crate::support_tests::Storage;
use crate::terms::Term;
use crate::tests::OutboxRow;

/// Như `org_tests::app`, thêm nơi lưu file mà khung xuất của core cần.
async fn app(test: &TestDatabase) -> (TestApp, Tree) {
    app_with(test, |builder, _| builder.provide::<dyn Storage>(Arc::new(MemoryStorage::new())))
        .await
}

/// File của exporter `content.<what>` do `who` xuất.
async fn export(app: &TestApp, what: &str, who: &str) -> String {
    let base = "/api/v1/kernel/exports";
    let body = json!({"exporter": format!("content.{what}")});
    let made = app.post(base).token(who).json(body).send().await.unwrap();
    assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.text());
    while app.run_jobs().await.unwrap() > 0 {}
    let uri = format!("{base}/{}/download", made.json()["data"]["id"].as_str().unwrap());
    let file = app.get(&uri).token(who).send().await.unwrap();
    assert_eq!(file.status_code(), StatusCode::OK, "{}", file.text());
    file.text().to_owned()
}

/// Hai file có cùng cột, ghép làm một.
async fn both(app: &TestApp, what: [&str; 2], who: &str) -> String {
    let (one, two) = (export(app, what[0], who).await, export(app, what[1], who).await);
    let (_, rows) = two.split_once("\r\n").unwrap();
    format!("{one}{rows}")
}

const ENTRIES: [&str; 2] = ["pages", "posts"];
const TERMS: [&str; 2] = ["categories", "tags"];

fn rows_of(file: &str) -> usize {
    csv::Table::read(file, &names(&ENTRY_COLUMNS), &["slug"], 100).unwrap().len()
}

async fn import(app: &TestApp, what: &str, who: &str, csv: &str) -> (StatusCode, Value) {
    call(app, "POST", &format!("/{what}/import"), who, Some(json!({ "csv": csv }))).await
}

/// Nhập phải thành công; trả (thêm, đổi, giữ nguyên).
async fn imported(app: &TestApp, what: &str, who: &str, csv: &str) -> (i64, i64, i64) {
    let (status, answer) = import(app, what, who, csv).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let number = |name: &str| answer["data"][name].as_i64().unwrap();
    (number("added"), number("changed"), number("unchanged"))
}

/// Nhập phải bị từ chối; trả các cặp (trường, mã) đã sắp.
async fn refused(app: &TestApp, what: &str, who: &str, csv: &str) -> Vec<(String, String)> {
    let (status, answer) = import(app, what, who, csv).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    let errors = answer["errors"].as_array().unwrap().iter();
    let mut found: Vec<_> =
        errors.map(|error| (text(&error["field"]), text(&error["code"]))).collect();
    found.sort();
    found
}

fn pair(field: &str, code: &str) -> (String, String) {
    (field.to_owned(), code.to_owned())
}

/// Số mục, số phiên bản đã lưu, số term, và thời điểm sửa mới nhất: đổi bất cứ thứ gì thì khác.
async fn state(app: &TestApp) -> (i64, i64, i64, Vec<(Uuid, i64)>) {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    let rows: Vec<Entry> = read.find::<Entry>().order_asc(Entry::ID).all().await.unwrap();
    (
        read.find::<Entry>().count().await.unwrap(),
        read.find::<Revision>().count().await.unwrap(),
        read.find::<Term>().count().await.unwrap(),
        rows.into_iter().map(|row| (row.id, row.updated_at.as_unix_micros())).collect(),
    )
}

/// Số event đã ghi.
async fn events(app: &TestApp) -> i64 {
    app.default_tenant().db().read_latest().find::<OutboxRow>().count().await.unwrap()
}

/// Chuyên mục hai cấp (hai ngôn ngữ), thẻ, bài có thân đủ định dạng và chữ giống công thức, trang cha con.
async fn seed(app: &TestApp, tree: &Tree) {
    let texts = json!([
        {"locale": "vi", "name": "Du lịch", "slug": "du-lich", "description": "=cmd|' /C calc'!A0"},
        {"locale": "en", "name": "Travel", "slug": "travel"},
    ]);
    let parent = made(app, "/terms", "north", json!({"kind": "category", "translations": texts}));
    let parent = id(&parent.await);
    let texts = json!([{"locale": "vi", "name": "Miền núi", "slug": "mien-nui"}]);
    let child = json!({"kind": "category", "parent_id": parent, "translations": texts});
    let child = id(&made(app, "/terms", "north", child).await);
    let texts = json!([{"locale": "vi", "name": "-50%", "slug": "khuyen-mai"}]);
    let tag = made(app, "/terms", "north", json!({"kind": "tag", "translations": texts})).await;
    let body = json!({"type": "doc", "content": [
        {"type": "heading", "attrs": {"level": 2}, "content": [{"type": "text", "text": "=1+1; \"x\", y"}]},
        {"type": "paragraph", "content": [
            {"type": "text", "text": "Xem ", "marks": [{"type": "bold"}]},
            {"type": "text", "text": "tại đây", "marks": [{"type": "link", "attrs": {"href": "https://example.com/a?b=1,2"}}]},
        ]},
    ]});
    let post = json!({"kind": "post", "locale": "vi", "title": "=HYPERLINK(\"x\")", "slug": "da-lat",
        "excerpt": "+ dòng một\n- dòng hai", "body": body, "org_id": tree.a.as_uuid()});
    let post = id(&made(app, "/entries", "north", post).await);
    let terms = json!({"term_ids": [child, id(&tag), parent]});
    let (status, _) =
        call(app, "PUT", &format!("/entries/{post}/terms"), "north", Some(terms)).await;
    assert_eq!(status, StatusCode::OK);
    publish(app, "north", &post).await;
    let page = id(&entry(app, "north", Some(tree.a), "page", "Giới thiệu", "gioi-thieu").await);
    let below = json!({"kind": "page", "locale": "vi", "title": "Đội ngũ", "slug": "a-doi-ngu",
        "parent_id": page, "org_id": tree.a.as_uuid()});
    made(app, "/entries", "north", below).await;
}

#[tokio::test]
async fn xuat_roi_nhap_lai_khong_doi_gi() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        seed(&app, &tree).await;
        let entries = both(&app, ENTRIES, "north").await;
        let terms = both(&app, TERMS, "north").await;
        // Chữ chạy được như công thức bị chặn ở cả hai file.
        assert!(entries.contains("\"'=HYPERLINK(\"\"x\"\")\""), "{entries}");
        assert!(entries.contains("\"'+ dòng một\n- dòng hai\""), "{entries}");
        assert!(terms.contains(",'=cmd|' /C calc'!A0,") && terms.contains(",'-50%,"), "{terms}");
        assert!(entries.contains(",mien-nui|du-lich,khuyen-mai,"), "{entries}");

        let before = state(&app).await;
        let written = events(&app).await;
        assert_eq!(imported(&app, "entries", "north", &entries).await, (0, 0, 3));
        assert_eq!(imported(&app, "terms", "north", &terms).await, (0, 0, 4));
        assert_eq!(state(&app).await, before);
        assert_eq!(events(&app).await, written);

        // Sang nhánh khác của khách: bỏ hai cột nói về bản gốc, đổi slug (địa chỉ là chung cả khách).
        let table = csv::Table::read(&entries, &names(&ENTRY_COLUMNS), &["slug"], 100).unwrap();
        let mut copy = csv::start(&names(&ENTRY_COLUMNS));
        // Con đứng trước cha trong file cũng được.
        for row in table.rows().collect::<Vec<_>>().into_iter().rev() {
            // Ô chép nguyên như trong file, kể cả dấu chặn công thức.
            let cells = names(&ENTRY_COLUMNS).map(|name| {
                let raw = row.raw(name).unwrap_or_default();
                let cell = match name {
                    "slug" => format!("{raw}-b"),
                    "parent" if !raw.is_empty() => format!("{raw}-b"),
                    "categories" | "tags" | "org_id" | "version" => String::new(),
                    _ => raw.to_owned(),
                };
                format!("\"{}\"", cell.replace('"', "\"\""))
            });
            copy.push_str(&format!("{}\r\n", cells.join(",")));
        }
        assert_eq!(imported(&app, "entries", "south", &copy).await, (3, 0, 0));
        let (_, all) = call(&app, "GET", "/entries?order=asc", "south", None).await;
        let made = all["data"].as_array().unwrap();
        assert_eq!(made.len(), 3);
        for one in made {
            assert_eq!(one["org_id"], json!(tree.b.as_uuid()));
            assert_eq!(one["status"], "draft", "nhập không bao giờ đăng");
        }
        let paths: Vec<_> = made.iter().map(|one| one["path"].as_str().unwrap()).collect();
        assert!(paths.contains(&"/gioi-thieu-b/a-doi-ngu-b"), "{paths:?}");
        // Cùng một nội dung, từng chữ.
        let again = both(&app, ENTRIES, "south").await;
        let bodies = |file: &str| -> Vec<(Option<String>, Option<String>, Option<String>)> {
            let table = csv::Table::read(file, &names(&ENTRY_COLUMNS), &["slug"], 100).unwrap();
            let cells = table
                .rows()
                .map(|row| (cell(&row, "title"), cell(&row, "excerpt"), cell(&row, "body")));
            let mut cells: Vec<_> = cells.collect();
            cells.sort();
            cells
        };
        assert_eq!(bodies(&again), bodies(&entries));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chay_thu_khong_ghi_va_nhap_lai_khong_trung() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let terms = "kind;term;locale;name;slug;parent\n;du-lich;;Du lịch;;\n;du-lich;en;Travel;travel;\n\
                     ;mien-nui;;Miền núi;;du-lich\ntag;khuyen-mai;;Khuyến mãi;;\n";
        let entries = "kind,slug,parent,title,body,categories,tags\n\
                       ,da-lat,,Đà Lạt,\"Đoạn một.\n\nĐoạn hai.\",mien-nui|du-lich|mien-nui,khuyen-mai\n\
                       page,gioi-thieu,,Giới thiệu,,,\npage,doi-ngu,gioi-thieu,Đội ngũ,,,\n";
        let empty = state(&app).await;
        let dry = |csv: &str| Some(json!({"csv": csv, "dry_run": true}));
        let (status, answer) = call(&app, "POST", "/terms/import", "north", dry(terms)).await;
        assert_eq!((status, &answer["data"]["added"]), (StatusCode::OK, &json!(3)), "{answer}");
        assert_eq!(answer["data"]["dry_run"], json!(true));
        assert_eq!(state(&app).await, empty);
        assert_eq!(imported(&app, "terms", "north", terms).await, (3, 1, 0));
        let (status, answer) = call(&app, "POST", "/entries/import", "north", dry(entries)).await;
        assert_eq!((status, &answer["data"]["added"]), (StatusCode::OK, &json!(3)), "{answer}");
        assert_eq!(state(&app).await.0, 0);
        assert_eq!(events(&app).await, 4);

        assert_eq!(imported(&app, "entries", "north", entries).await, (3, 0, 0));
        let after = state(&app).await;
        assert_eq!(imported(&app, "entries", "north", entries).await, (0, 0, 3));
        assert_eq!(imported(&app, "terms", "north", terms).await, (0, 0, 4));
        assert_eq!(state(&app).await, after);

        // Sửa một ô: chỉ mục đó đổi, ô trống giữ nguyên thứ đang có.
        let changed = "slug,title,excerpt\nda-lat,Đà Lạt mùa hoa,\n";
        assert_eq!(imported(&app, "entries", "north", changed).await, (0, 1, 0));
        let renamed = "term,locale,description\ndu-lich,,Mọi chuyến đi\n";
        assert_eq!(imported(&app, "terms", "north", renamed).await, (0, 1, 0));
        // Đúng các event mà bộ quét nội dung nghe (`moderation.rs`): mục nhập từ file cũng được quét sau khi lưu.
        let rows = app.default_tenant().db().read_latest().find::<OutboxRow>().all().await.unwrap();
        for (name, times) in [
            ("content.entry_created", 3),
            ("content.entry_updated", 1),
            ("content.term_created", 3),
            ("content.term_updated", 2),
        ] {
            assert_eq!(rows.iter().filter(|row| row.name == name).count(), times, "{name}");
        }
        let (_, found) = call(&app, "GET", "/entries?q=mua+hoa", "north", None).await;
        let post = id(&found["data"][0]);
        let (_, post) = call(&app, "GET", &format!("/entries/{post}"), "north", None).await;
        let paragraph = |text: &str| {
            json!({"type": "paragraph", "content": [{"type": "text", "text": text}]})
        };
        let content = json!([paragraph("Đoạn một."), paragraph("Đoạn hai.")]);
        assert_eq!(post["data"]["body"]["content"], content);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dong_sai_thi_khong_ghi_gi_va_noi_dung_dong() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        seed(&app, &tree).await;
        let before = state(&app).await;
        let bad = "kind,locale,slug,parent,title,body,categories,org_id,version\n\
                   ,,hop-le,,Hợp lệ,,,,\n\
                   ,,Sai Slug,,Tên,,,,\n\
                   ,,khong-ten,,,,,,\n\
                   ,xx,ngon-ngu,,Tên,,,,\n\
                   page,,mo-coi,khong-co,Tên,,,,\n\
                   ,,chuyen-muc,,Tên,,khong-co,,\n\
                   page,,a-doi-ngu,gioi-thieu,,,,,v1\n\
                   ,,da-lat,,Đổi,,,,v1\n\
                   ,,moi,,Tên,,,,v1\n";
        let expected = [
            pair("lines.10.version", "not_found"),
            pair("lines.3.slug", "format"),
            pair("lines.4.title", "length"),
            pair("lines.5.locale", "content.locale_not_allowed"),
            pair("lines.6.parent", "not_found"),
            pair("lines.7.categories", "not_found"),
            pair("lines.9.version", "stale"),
        ];
        assert_eq!(refused(&app, "entries", "north", bad).await, expected);

        // Lỗi đọc được ngay từ ô.
        let cells = "kind,slug,parent,body,org_id,version\nx,,,,,\n,a,cha,{hỏng,1,\n,b,,,,xyz\n,c,,,,\n,c,,,,\n";
        let expected = [
            pair("lines.2.kind", "invalid"),
            pair("lines.2.slug", "required"),
            pair("lines.3.body", "json"),
            pair("lines.3.org_id", "format"),
            pair("lines.3.parent", "not_allowed"),
            pair("lines.4.version", "format"),
            pair("lines.6.slug", "duplicate"),
        ];
        assert_eq!(refused(&app, "entries", "north", cells).await, expected);
        for (csv, problem) in [
            ("", pair("lines.1", "columns")),
            ("title\nx", pair("lines.1", "columns")),
            ("slug,la\nx,y", pair("lines.1", "columns")),
            ("slug\n\"x", pair("lines.2", "quote")),
            ("slug\nx,y", pair("lines.2", "cells")),
            (&format!("slug{}", "\nx".repeat(501)), pair("csv", "rows")),
        ] {
            assert_eq!(refused(&app, "entries", "north", csv).await, [problem], "{csv:.30}");
        }

        // Thân bài qua đúng bộ kiểm của REST.
        let node = json!({"type": "doc", "content": [{"type": "paragraph", "content": [
            {"type": "text", "text": "x", "marks": [{"type": "link", "attrs": {"href": "javascript:alert(1)"}}]},
        ]}]});
        let mut xss = csv::start(&["slug", "title", "body"]);
        csv::line(&mut xss, &["xss", "Tên", &node.to_string()]);
        csv::line(&mut xss, &["html", "Tên", r#"{"type":"doc","content":[{"type":"html"}]}"#]);
        let problems = refused(&app, "entries", "north", &xss).await;
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems.iter().all(|(field, _)| field.contains(".body")), "{problems:?}");

        // Trang không dời được, mục không chuyển nút được bằng file.
        let fixed = format!(
            "kind,slug,parent,org_id\npage,gioi-thieu,a-doi-ngu,\n,da-lat,,{}\n",
            tree.a1.as_uuid()
        );
        let expected = [pair("lines.2.parent", "fixed"), pair("lines.3.org_id", "unit_mismatch")];
        assert_eq!(refused(&app, "entries", "north", &fixed).await, expected);

        let terms = "kind,term,locale,name,slug,parent\n\
                     ,du-lich,,,khac,\n,mien-nui,en,Travel 2,travel-2,\n,vong,,Vòng,,khong-co\n\
                     tag,the,,Thẻ,,du-lich\n,moi,,Mới,khac-khoa,\n,trong,,,,\n,du-lich,,,,mien-nui\n";
        let expected = [
            pair("lines.2.slug", "fixed"),
            pair("lines.4.parent", "not_found"),
            pair("lines.5.parent", "not_allowed"),
            pair("lines.6.slug", "differs_from_key"),
            pair("lines.7.name", "length"),
            pair("lines.8.term", "duplicate"),
        ];
        let without_last = terms.replace(",du-lich,,,,mien-nui\n", "");
        assert_eq!(refused(&app, "terms", "north", terms).await, expected[5..]);
        assert_eq!(refused(&app, "terms", "north", &without_last).await, expected[..5]);
        let cycle = "term,parent\ndu-lich,mien-nui\n";
        let expected = [pair("lines.2.parent", "content.term_cycle")];
        assert_eq!(refused(&app, "terms", "north", cycle).await, expected);
        // Slug của ngôn ngữ thêm vào đã có chỗ khác dùng.
        let taken = "term,locale,name,slug\nmien-nui,en,Travel,travel\n";
        let expected = [pair("lines.2.slug", "content.term_slug_taken")];
        assert_eq!(refused(&app, "terms", "north", taken).await, expected);
        assert_eq!(state(&app).await, before);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhanh_khac_khong_xuat_khong_sua_khong_do_duoc() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        seed(&app, &tree).await;
        // Chỉ dòng tên cột.
        let header = |names: &[&str]| format!("\u{feff}{}\r\n", names.join(","));
        for what in ENTRIES {
            assert_eq!(export(&app, what, "south").await, header(&names(&ENTRY_COLUMNS)), "{what}");
        }
        for what in TERMS {
            assert_eq!(export(&app, what, "south").await, header(&names(&TERM_COLUMNS)), "{what}");
        }
        // Đoán đúng hay sai nội dung của nhánh A đều nhận một câu như nhau.
        for title in ["=HYPERLINK(\"x\")", "Đoán"] {
            let mut guess = csv::start(&["slug", "title"]);
            csv::line(&mut guess, &["da-lat", title]);
            let expected = [pair("lines.2.slug", "no_access")];
            assert_eq!(refused(&app, "entries", "south", &guess).await, expected, "{title}");
        }
        for name in ["Du lịch", "Đoán"] {
            let guess = format!("term,name\ndu-lich,{name}\n");
            let expected = [pair("lines.2.term", "no_access")];
            assert_eq!(refused(&app, "terms", "south", &guess).await, expected, "{name}");
        }
        // Không gắn được chuyên mục của nhánh A, không tạo được ở nút của nhánh A.
        // Khoá có ở nhánh A và khoá không có ở đâu: cùng cột, cùng mã, cùng câu. Trang cha cũng vậy.
        for (columns, taken, free) in [
            ("slug,title,categories", "du-lich", "khong-co"),
            ("slug,title,tags", "khuyen-mai", "khong-co"),
            ("kind,slug,title,parent", "gioi-thieu", "khong-co"),
        ] {
            let kind = if columns.starts_with("kind") { "page," } else { "" };
            let mut said = Vec::new();
            for key in [taken, free] {
                let csv = format!("{columns}\n{kind}moi,Tên,{key}\n");
                let (status, answer) = import(&app, "entries", "south", &csv).await;
                assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
                said.push(answer["errors"].to_string().replace(key, "KEY"));
            }
            assert_eq!(said[0], said[1], "{columns}");
        }
        // Trang cha có hay không ở nút không với tới: vẫn chỉ báo là không với tới nút.
        for parent in ["gioi-thieu", "khong-co"] {
            let there = format!(
                "kind,slug,title,parent,org_id\npage,moi,Tên,{parent},{}\n",
                tree.a.as_uuid()
            );
            let expected = [pair("lines.2.org_id", "org_out_of_scope")];
            assert_eq!(refused(&app, "entries", "south", &there).await, expected, "{parent}");
        }
        for (what, key) in [("entries", "slug,title"), ("terms", "term,name")] {
            let there = format!("{key},org_id\nmoi,Tên,{}\n", tree.a.as_uuid());
            let expected = [pair("lines.2.org_id", "org_out_of_scope")];
            assert_eq!(refused(&app, what, "south", &there).await, expected, "{what}");
        }
        // `unit` chỉ đọc: xuất được đúng nút A, không nhập được.
        entry(&app, "north", Some(tree.a1), "page", "Dưới A", "duoi-a").await;
        let before = state(&app).await;
        assert_eq!(rows_of(&export(&app, "pages", "unit").await), 2);
        assert_eq!(rows_of(&export(&app, "pages", "north").await), 3);
        for what in ["entries", "terms"] {
            let (status, _) = import(&app, what, "unit", "slug\nx\n").await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{what}");
        }
        // Người có quyền ở nhiều nút phải nêu nút của mục mới.
        assert_eq!(state(&app).await, before);
    })
    .await
    .unwrap();
}

/// Người chỉ có `content.write_own` sửa được bài của mình qua file, không sửa được bài của người khác; bài đang đăng đổi chuyên mục thì
/// cần `content.publish`.
#[tokio::test]
async fn quyen_nhu_rest() {
    TestDatabase::run(async |test| {
        let own = ["content.read", "content.write_own"];
        let write = ["content.read", "content.write"];
        let app = TestApp::builder(test)
            .user("boss", 4, &ALL)
            .user("own", 5, &own)
            .user("writer", 6, &write)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let mine = "slug,title\ncua-toi,Của tôi\n";
        assert_eq!(imported(&app, "entries", "own", mine).await, (1, 0, 0));
        let theirs = "slug,title\ncua-sep,Của sếp\n";
        assert_eq!(imported(&app, "entries", "boss", theirs).await, (1, 0, 0));
        let edit = "slug,title\ncua-toi,Sửa\ncua-sep,Sửa\n";
        let expected = [pair("lines.3.slug", "no_access")];
        assert_eq!(refused(&app, "entries", "own", edit).await, expected);
        assert_eq!(imported(&app, "entries", "writer", edit).await, (0, 2, 0));

        let term = "term,name\ntin,Tin\n";
        assert_eq!(import(&app, "terms", "writer", term).await.0, StatusCode::FORBIDDEN);
        assert_eq!(imported(&app, "terms", "boss", term).await, (1, 0, 0));
        let (_, found) = call(&app, "GET", "/entries?q=sua&order=asc", "boss", None).await;
        publish(&app, "boss", &id(&found["data"][1])).await;
        let link = "slug,categories\ncua-toi,tin\ncua-sep,tin\n";
        let expected = [pair("lines.3.categories", "permission_denied")];
        assert_eq!(refused(&app, "entries", "writer", link).await, expected);
        assert_eq!(imported(&app, "entries", "boss", link).await, (0, 2, 0));
    })
    .await
    .unwrap();
}

/// Tool cùng kết quả với REST; mục và chữ nhập qua tool mang nhãn `ai_generated`.
#[tokio::test]
async fn tool_khop_rest_va_gan_nhan_ai() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let client = app.mcp("north").await.unwrap();
        let use_tool = async |name: &'static str, args: Value| {
            let answer = client.call_tool(tool(name, args)).await.unwrap();
            assert_ne!(answer.is_error, Some(true), "{answer:?}");
            answer.structured_content.unwrap()["data"].take()
        };
        let terms = json!({"csv": "term,name\ntin,Tin\n"});
        let done = use_tool("content.import_terms", terms).await;
        assert_eq!(done, json!({"added": 1, "changed": 0, "unchanged": 0, "dry_run": false}));
        let entries = json!({"csv": "slug,title,categories\nmay,Máy viết,tin\n"});
        let mut trial = entries.clone();
        trial["dry_run"] = json!(true);
        assert_eq!(use_tool("content.import_entries", trial).await["added"], 1);
        assert_eq!(state(&app).await.0, 0);
        assert_eq!(use_tool("content.import_entries", entries).await["added"], 1);
        let (_, found) = call(&app, "GET", "/entries", "north", None).await;
        let post = id(&found["data"][0]);
        let (_, ai) = call(&app, "GET", &format!("/entries/{post}/ai"), "north", None).await;
        assert_eq!(ai["data"]["label"], "ai_generated", "{ai}");
        let (_, terms) = call(&app, "GET", "/terms", "north", None).await;
        assert_eq!(terms["data"][0]["translations"][0]["ai_label"], "ai_generated");

        // Xuất qua tool của core: đúng file của REST.
        let made = use_tool("kernel.create_export", json!({"exporter": "content.posts"})).await;
        while app.run_jobs().await.unwrap() > 0 {}
        let file = use_tool("kernel.download_export", json!({"id": made["id"]})).await;
        assert!(file.to_string().contains("may,,Máy viết"), "{file}");
    })
    .await
    .unwrap();
}

/// Hai người nhập cùng một file cùng lúc: không lỗi, không trùng.
#[tokio::test]
async fn hai_luot_nhap_cung_luc() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let mut file = csv::start(&["slug", "title"]);
        for n in 0..30 {
            csv::line(&mut file, &[format!("bai-{n}"), format!("Bài {n}")]);
        }
        let (one, two) = tokio::join!(
            imported(&app, "entries", "north", &file),
            imported(&app, "entries", "north", &file),
        );
        let mut both = [one, two];
        both.sort_unstable();
        assert_eq!(both, [(0, 0, 30), (30, 0, 0)]);
        assert_eq!(state(&app).await.0, 30);
    })
    .await
    .unwrap();
}

/// File cố ý tốn bộ nhớ hay thời gian: từ chối nhanh, trước khi dựng gì từ nó.
#[tokio::test]
async fn file_co_y_ton_bo_nho_bi_tu_choi_ngay() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let paragraphs = format!("slug,title,body\nx,Tên,\"{}\"\n", "a\n".repeat(3_000_000));
        let nodes = format!("{{\"a\":[{}0]}}", "[],".repeat(300_000));
        let mut json = csv::start(&["slug", "title", "body"]);
        csv::line(&mut json, &["x", "Tên", &nodes]);
        let columns: String = (0..900_000).map(|n| format!("c{n},")).collect();
        let cells = format!("slug\n{}", ",".repeat(9_000_000));
        let keys: String = (0..1_000_000).map(|n| format!("k{n}|")).collect();
        let keys = format!("slug,tags\nx,{keys}\n");
        let started = std::time::Instant::now();
        for (file, problem) in [
            (&keys, pair("lines.2.tags", "length")),
            (&paragraphs, pair("lines.2.body", "size")),
            (&json, pair("lines.2.body", "size")),
            (&columns, pair("lines.1", "columns")),
            (&cells, pair("lines.2", "cells")),
        ] {
            assert_eq!(refused(&app, "entries", "north", file).await, [problem], "{file:.40}");
        }
        assert!(started.elapsed().as_secs() < 60, "{:?}", started.elapsed());
    })
    .await
    .unwrap();
}

/// Hai thẻ cùng slug ở hai ngôn ngữ khác nhau: khoá trong file nói rõ thẻ nào, nên xuất rồi nhập lại không đổi thẻ của bài.
#[tokio::test]
async fn khoa_cua_the_chua_co_ten_o_ngon_ngu_mac_dinh() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let tag = |texts: Value| json!({"kind": "tag", "translations": texts});
        let vi = tag(json!([{"locale": "vi", "name": "Cô vi", "slug": "covid-19"}]));
        made_term(&app, "/terms", "north", vi).await;
        let en = tag(json!([{"locale": "en", "name": "Covid", "slug": "covid-19"}]));
        let en = id(&made_term(&app, "/terms", "north", en).await);
        assert_eq!(imported(&app, "entries", "north", "slug,title\nbai,Bài\n").await, (1, 0, 0));
        let (_, found) = call(&app, "GET", "/entries", "north", None).await;
        let post = id(&found["data"][0]);
        let terms = Some(json!({"term_ids": [en]}));
        let uri = format!("/entries/{post}/terms");
        assert_eq!(call(&app, "PUT", &uri, "north", terms).await.0, StatusCode::OK);

        let entries = both(&app, ENTRIES, "north").await;
        assert!(entries.contains(",en:covid-19,"), "{entries}");
        assert_eq!(imported(&app, "entries", "north", &entries).await, (0, 0, 1));
        let terms = both(&app, TERMS, "north").await;
        assert_eq!(imported(&app, "terms", "north", &terms).await, (0, 0, 2));

        // Một thẻ nêu hai lần bằng hai khoá: gắn một lần. Thêm tên tiếng Việt cho nó để có hai khoá.
        let more = "kind,term,locale,name,slug\ntag,en:covid-19,vi,Dịch,dich\n";
        assert_eq!(imported(&app, "terms", "north", more).await, (0, 1, 0));
        let twice = "slug,tags\nbai,dich|en:covid-19\n";
        assert_eq!(imported(&app, "entries", "north", twice).await, (0, 0, 1));
        let twice = "slug,title,tags\nmoi,Mới,dich|en:covid-19\nsau,Sau,dich\n";
        assert_eq!(imported(&app, "entries", "north", twice).await, (2, 0, 0));

        // Thứ mới ở ngôn ngữ khác phải nói ngôn ngữ trong khoá, không thì lần nhập sau tạo trùng.
        let wrong = "term,locale,name\nnews,en,News\n";
        let expected = [pair("lines.2.locale", "differs_from_key")];
        assert_eq!(refused(&app, "terms", "north", wrong).await, expected);
        let right = "term,locale,name\nen:news,en,News\n";
        assert_eq!(imported(&app, "terms", "north", right).await, (1, 0, 0));
        assert_eq!(imported(&app, "terms", "north", right).await, (0, 0, 1));
    })
    .await
    .unwrap();
}

/// Chữ trông như công thức hay như dấu chặn, ở bất cứ đâu: xuất rồi nhập lại còn nguyên từng ký tự.
#[tokio::test]
async fn chu_dac_biet_con_nguyen_sau_khi_xuat_va_nhap_lai() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let odd = [
            "a;'=1", "'=1", "''=1", "'\"=1", "=1;'=2", "x\n'- y", "'nháy", "+84", "＝1", "a\t'=b",
        ];
        for (n, text) in odd.iter().enumerate() {
            let body = json!({"type": "doc", "content": [
                {"type": "paragraph", "content": [{"type": "text", "text": text}]},
            ]});
            let post = json!({"kind": "post", "locale": "vi", "title": text.replace(['\n', '\t'], " "),
                "slug": format!("bai-{n}"), "excerpt": text, "body": body, "org_id": tree.a.as_uuid()});
            made(&app, "/entries", "north", post).await;
        }
        let before = state(&app).await;
        let file = export(&app, "posts", "north").await;
        let all = i64::try_from(odd.len()).unwrap();
        assert_eq!(imported(&app, "entries", "north", &file).await, (0, 0, all));
        assert_eq!(state(&app).await, before);
    })
    .await
    .unwrap();
}

/// Nhiều mục hơn một lượt đọc: đủ mọi mục, mỗi mục một lần.
#[tokio::test]
async fn xuat_nhieu_luot_du_va_khong_lap() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let mut file = csv::start(&["slug", "title"]);
        for n in 0..120 {
            csv::line(&mut file, &[format!("bai-{n}"), format!("Bài {n}")]);
        }
        assert_eq!(imported(&app, "entries", "north", &file).await, (120, 0, 0));
        let out = export(&app, "posts", "north").await;
        let table = csv::Table::read(&out, &names(&ENTRY_COLUMNS), &["slug"], 500).unwrap();
        let slugs: std::collections::BTreeSet<_> =
            table.rows().filter_map(|row| cell(&row, "slug")).collect();
        assert_eq!((table.len(), slugs.len()), (120, 120));
    })
    .await
    .unwrap();
}

/// Cây chuyên mục xáo trộn trong file: vẫn tạo được, cha trước con.
#[tokio::test]
async fn chuyen_muc_con_dung_truoc_cha_trong_file() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let terms = "term,locale,name,parent\nba,,Ba,hai\nba,en,Three,\nhai,,Hai,mot\nmot,,Một,\n";
        assert_eq!(imported(&app, "terms", "north", terms).await, (3, 1, 0));
        assert_eq!(imported(&app, "terms", "north", terms).await, (0, 0, 4));
        let vong = "term,name,parent\nx,X,y\ny,Y,x\n";
        let expected = [pair("lines.2.parent", "not_found"), pair("lines.3.parent", "not_found")];
        assert_eq!(refused(&app, "terms", "north", vong).await, expected);
    })
    .await
    .unwrap();
}

#[test]
fn xep_cha_truoc_con_giu_thu_tu_con_lai() {
    let mut lines =
        vec![("c", Some("b")), ("a", None), ("b", Some("a")), ("d", None), ("x", Some("x"))];
    parents_first(&mut lines, |line| line.0, |line| line.1);
    let order: Vec<_> = lines.into_iter().map(|line| line.0).collect();
    assert_eq!(order, ["a", "d", "b", "c", "x"]);
}
