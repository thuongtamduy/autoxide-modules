//! Từ khoá của cửa hàng, bộ mặc định, nhập / xuất file.

use super::*;

/// (trường, mã lỗi) của câu trả lời 422.
fn problems(answer: &Value) -> Vec<(String, String)> {
    let errors = answer["errors"].as_array().unwrap_or_else(|| panic!("{answer}"));
    errors.iter().map(|one| (text(one, "field").to_owned(), text(one, "code").to_owned())).collect()
}

#[tokio::test]
async fn them_sua_xoa_tu_khoa() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let body = json!({"phrase": "  Hàng   xách tay ", "except": ["không bán hàng xách tay"], "group": "tobacco"});
        let made = ok(&app, "ada", "POST", "/keywords", Some(body)).await["data"].clone();
        assert_eq!(text(&made, "phrase"), "Hàng xách tay");
        assert_eq!((&made["enabled"], &made["match_accents"]), (&json!(true), &json!(false)));
        // Trùng khi bỏ dấu và hoa thường.
        let (status, answer) =
            send(&app, "ada", "POST", "/keywords", "", Some(json!({"phrase": "HANG XACH TAY"}))).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(text(&answer, "code"), "moderation.keyword_exists");

        let uri = format!("/keywords/{}", text(&made, "id"));
        let change = json!({"match_accents": true, "except": [], "enabled": false});
        let (status, _) = send(&app, "ada", "PUT", &uri, "", Some(change.clone())).await;
        assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
        let (status, changed) =
            send(&app, "ada", "PUT", &uri, text(&made, "version"), Some(change.clone())).await;
        assert_eq!(status, StatusCode::OK, "{changed}");
        assert_eq!((&changed["data"]["group"], &changed["data"]["enabled"]), (&Value::Null, &json!(false)));
        let (status, _) = send(&app, "ada", "PUT", &uri, text(&made, "version"), Some(change)).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);

        add_keyword(&app, "an toàn").await;
        let listed = ok(&app, "ada", "GET", "/keywords", None).await;
        let phrases: Vec<&str> =
            listed["data"].as_array().unwrap().iter().map(|row| text(row, "phrase")).collect();
        assert_eq!(phrases, ["an toàn", "Hàng xách tay"]);
        assert_eq!(tool(&app, "ada", "list_keywords", json!({})).await, listed["data"]);

        let (status, _) = send(&app, "ada", "DELETE", &uri, "*", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, answer) = send(&app, "ada", "DELETE", &uri, "*", None).await;
        assert_eq!((status, text(&answer, "code")), (StatusCode::NOT_FOUND, "moderation.keyword_not_found"));
        // Không quyền thì không sửa được, qua REST lẫn tool.
        let (status, _) =
            send(&app, "bob", "POST", "/keywords", "", Some(json!({"phrase": "abc"}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let mcp = app.mcp("bob").await.unwrap();
        let refused = mcp.call_tool(autoxide_testkit::tool("moderation.create_keyword", json!({"phrase": "abc"}))).await;
        assert!(refused.is_err() || refused.unwrap().is_error == Some(true));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tu_khoa_sai_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let long = "a".repeat(81);
        let one = |field: &str, code: &str| vec![(field.to_owned(), code.to_owned())];
        for (body, expected) in [
            // Không nhận biểu thức chính quy hay ký tự lạ.
            (json!({"phrase": "(a+)+$"}), one("phrase", "characters")),
            (json!({"phrase": "pod.*"}), one("phrase", "characters")),
            (json!({"phrase": "=cmd()"}), one("phrase", "characters")),
            (json!({"phrase": ""}), one("phrase", "characters")),
            (json!({"phrase": "a"}), one("phrase", "length")),
            (json!({"phrase": long}), one("phrase", "length")),
            (json!({"phrase": "a b c d e f g h i"}), one("phrase", "words")),
            (json!({"phrase": "pod", "except": ["cà phê"]}), one("except", "keyword")),
            (json!({"phrase": "pod", "except": vec!["pod a"; 21]}), one("except", "length")),
            (json!({"phrase": "pod", "group": "nope"}), one("group", "choice")),
        ] {
            let (status, answer) =
                send(&app, "ada", "POST", "/keywords", "", Some(body.clone())).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}: {answer}");
            assert_eq!(problems(&answer), expected, "{body}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tat_bat_bo_mac_dinh() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        for name in ["Pod nho", "Xì gà"] {
            let id = shelf.put(&tenant, root(&app), name);
            saved(&tenant, id).await;
        }
        settle(&app).await;
        assert_eq!(titles(&app, "ada", "").await, ["Xì gà", "Pod nho"]);
        let minute = || app.clock().advance(autoxide_kernel::time::Duration::from_mins(1));

        // Tắt cả nhóm: mục cũ của nhóm đó tự đóng.
        let off = Some(json!({"enabled": false}));
        ok(&app, "ada", "PUT", "/defaults/tobacco", off.clone()).await;
        ok(&app, "ada", "PUT", "/defaults/tobacco", off.clone()).await;
        minute();
        settle(&app).await;
        assert_eq!(titles(&app, "ada", "").await, ["Pod nho"]);
        assert_eq!(super::flow::rows(&app).await, 1);
        let shown = ok(&app, "ada", "GET", "/defaults", None).await["data"].clone();
        let group = shown["groups"].as_array().unwrap().iter().find(|g| g["code"] == "tobacco");
        assert_eq!(
            (&group.unwrap()["enabled"], &group.unwrap()["keywords"][0]["enabled"]),
            (&json!(false), &json!(false))
        );

        // Tắt một từ, bằng tool.
        let body = json!({"code": "e-cigarettes.pod", "enabled": false});
        let done = tool(&app, "ada", "switch_default_keyword", body).await;
        assert_eq!(done["enabled"], json!(false));
        minute();
        settle(&app).await;
        assert_eq!(titles(&app, "ada", "").await, Vec::<String>::new());
        // Bật lại thì hàng cũ được báo lại.
        ok(&app, "ada", "PUT", "/defaults/tobacco", Some(json!({"enabled": true}))).await;
        minute();
        settle(&app).await;
        assert_eq!(titles(&app, "ada", "").await, ["Xì gà"]);
        let (status, answer) = send(&app, "ada", "PUT", "/defaults/nope", "", off).await;
        assert_eq!(
            (status, text(&answer, "code")),
            (StatusCode::NOT_FOUND, "moderation.default_not_found")
        );
    })
    .await
    .unwrap();
}

/// Cửa hàng khai lại một từ có sẵn để thêm cụm loại trừ: bản của cửa hàng thay bản có sẵn, không báo hai lần.
#[tokio::test]
async fn tu_cua_cua_hang_thay_tu_co_san() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        let body = json!({"phrase": "Vape", "group": "e-cigarettes", "except": ["vape park"]});
        ok(&app, "ada", "POST", "/keywords", Some(body)).await;
        for name in ["Vape Park Hotel", "Vape nho"] {
            let id = shelf.put(&tenant, root(&app), name);
            saved(&tenant, id).await;
        }
        settle(&app).await;
        let item = only(&app).await;
        assert_eq!(text(&item, "title"), "Vape nho");
        assert_eq!(item["matches"].as_array().unwrap().len(), 1);
        assert_eq!(item["matches"][0]["own"], json!(true));
        // Tắt bản của cửa hàng là thôi tìm từ đó, không phải trả lại bản có sẵn.
        let words = ok(&app, "ada", "GET", "/keywords", None).await;
        let uri = format!("/keywords/{}", text(&words["data"][0], "id"));
        let off = json!({"match_accents": false, "except": [], "enabled": false});
        let shown = ok(&app, "ada", "GET", "/defaults", None).await;
        let phrase = crate::matcher::key(text(&words["data"][0], "phrase"));
        let groups = shown["data"]["groups"].as_array().unwrap();
        let mut all = groups.iter().flat_map(|group| group["keywords"].as_array().unwrap());
        let same = all.find(|word| crate::matcher::key(text(word, "phrase")) == phrase).unwrap();
        assert_eq!((&same["enabled"], &same["replaced"]), (&json!(false), &json!(true)));
        assert_eq!(send(&app, "ada", "PUT", &uri, "*", Some(off)).await.0, StatusCode::OK);
        app.clock().advance(autoxide_kernel::time::Duration::from_mins(1));
        settle(&app).await;
        assert_eq!(titles(&app, "ada", "").await, Vec::<String>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhap_xuat_file() {
    TestDatabase::run(async |test| {
        let app = exporting(test, &Arc::default()).build().await.unwrap();
        add_keyword(&app, "hàng nhái").await;
        let csv = "\u{feff}phrase,except,accents,enabled,group\r\n\
                   hàng xách tay,\"không bán hàng xách tay|hàng xách tay chính hãng\",có,,\r\n\
                   Hàng nhái,,false,false,tobacco\r\n";
        let body = |dry_run: bool| Some(json!({"csv": csv, "dry_run": dry_run}));
        let expected =
            |dry_run: bool| json!({"added": 1, "changed": 1, "unchanged": 0, "dry_run": dry_run});
        // Chạy thử không ghi gì.
        let tried = ok(&app, "ada", "POST", "/keywords/import", body(true)).await;
        assert_eq!(tried["data"], expected(true));
        let count = async || {
            ok(&app, "ada", "GET", "/keywords", None).await["data"].as_array().unwrap().len()
        };
        assert_eq!(count().await, 1);
        assert_eq!(
            ok(&app, "ada", "POST", "/keywords/import", body(false)).await["data"],
            expected(false)
        );
        assert_eq!(count().await, 2);

        // Xuất rồi nhập lại: không đổi gì, qua REST và tool như nhau.
        let (_, file) = export(&app, "bob").await;
        assert!(
            file.contains(
                "hàng xách tay,,true,không bán hàng xách tay|hàng xách tay chính hãng,true"
            ),
            "{file}"
        );
        assert!(
            file.contains("Hàng nhái,tobacco,false,,false")
                || file.contains("hàng nhái,tobacco,false,,false"),
            "{file}"
        );
        let same = json!({"added": 0, "changed": 0, "unchanged": 2, "dry_run": false});
        let back = json!({"csv": file, "dry_run": false});
        let rest = ok(&app, "ada", "POST", "/keywords/import", Some(back.clone())).await;
        assert_eq!(rest["data"], same);
        assert_eq!(tool(&app, "ada", "import_keywords", back).await, same);

        // Dòng sai: nêu từng dòng theo số dòng trong file, không ghi gì.
        let bad = "phrase,enabled\nmới tinh,\n(x),maybe\n\nMOI TINH,true\n";
        let (status, answer) =
            send(&app, "ada", "POST", "/keywords/import", "", Some(json!({"csv": bad}))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let expected = [
            ("lines.3.enabled", "invalid"),
            ("lines.3.phrase", "characters"),
            ("lines.5.phrase", "duplicate"),
        ];
        assert_eq!(
            problems(&answer),
            expected.map(|(field, code)| (field.to_owned(), code.to_owned()))
        );
        assert_eq!(count().await, 2);
        for (bad, field, code) in [
            ("name\nx", "lines.1", "columns"),
            ("", "lines.1", "columns"),
            ("phrase\na,b", "lines.2", "columns"),
            ("phrase\n\"ab", "lines.2", "quote"),
        ] {
            let (_, answer) =
                send(&app, "ada", "POST", "/keywords/import", "", Some(json!({"csv": bad}))).await;
            assert_eq!(problems(&answer), [(field.to_owned(), code.to_owned())], "{bad:?}");
        }
        // Dòng đầu rất nhiều cột, dòng sau rất nhiều ô: từ chối ngay, không so từng cặp tên cột.
        let names: String = (0..120_000).map(|n| format!("c{n},")).collect();
        let cells = format!("phrase\n{}", ",".repeat(900_000));
        let started = std::time::Instant::now();
        for (bad, field) in [(names, "lines.1"), (cells, "lines.2")] {
            let (_, answer) =
                send(&app, "ada", "POST", "/keywords/import", "", Some(json!({"csv": bad}))).await;
            assert_eq!(problems(&answer), [(field.to_owned(), "columns".to_owned())]);
        }
        assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
    })
    .await
    .unwrap();
}

/// App xuất được file: core kiểm lại người yêu cầu trước mỗi trang, và file nằm ở kho.
fn exporting<'a>(test: &'a TestDatabase, shelf: &Arc<Shelf>) -> TestAppBuilder<'a> {
    let storage = Arc::new(autoxide_testkit::MemoryStorage::new());
    builder(test, shelf).publish_users().provide::<dyn Storage>(storage)
}

/// Xuất từ khoá bằng `who` qua khung xuất của core; trả (đường dẫn tải, nội dung file).
async fn export(app: &TestApp, who: &str) -> (String, String) {
    let done = start_export(app, who).await;
    assert_eq!(text(&done, "status"), "succeeded", "{done}");
    let path = format!("{EXPORTS}/{}/download", text(&done, "id"));
    let file = app.get(&path).token(who).send().await.unwrap();
    assert_eq!(file.status_code(), StatusCode::OK, "{}", file.text());
    (path, file.text())
}

const EXPORTS: &str = "/api/v1/kernel/exports";

/// Yêu cầu xuất rồi chạy job; trả lượt xuất khi đã xong.
async fn start_export(app: &TestApp, who: &str) -> Value {
    let body = json!({"exporter": "moderation.keywords"});
    let made = app.post(EXPORTS).token(who).json(body).send().await.unwrap();
    assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.text());
    settle(app).await;
    let uri = format!("{EXPORTS}/{}", text(&made.json()["data"], "id"));
    app.get(&uri).token(who).send().await.unwrap().json()["data"].clone()
}

/// Đủ 500 từ (nhiều trang của khung xuất) ra một file nhập lại được; chỉ người đã yêu cầu tải được; người của một nhánh không xuất được
/// từ khoá chung.
#[tokio::test]
async fn xuat_du_moi_tu_va_dung_nguoi() {
    TestDatabase::run(async |test| {
        let shelf = Arc::new(Shelf::default());
        let branch = autoxide_kernel::tenancy::OrgId::from_uuid(Uuid::now_v7());
        let read = [("moderation.read", autoxide_kernel::access::Scope::Subtree)];
        let app = exporting(test, &shelf).member("north", 11, branch, &read).build().await.unwrap();
        let words: String =
            (0..500).map(|n| format!("từ số {n},từ số {n} a|b từ số {n}\n")).collect();
        let csv = format!("phrase,except\n{words}");
        ok(&app, "ada", "POST", "/keywords/import", Some(json!({"csv": csv}))).await;

        let (path, file) = export(&app, "ada").await;
        assert_eq!(file.trim_end().lines().count(), 501);
        let again = json!({"csv": file});
        let again = ok(&app, "ada", "POST", "/keywords/import", Some(again)).await;
        assert_eq!(again["data"]["unchanged"], json!(500));
        let answer = app.get(&path).token("bob").send().await.unwrap();
        assert_ne!(answer.status_code(), StatusCode::OK, "{}", answer.text());

        let refused = start_export(&app, "north").await;
        assert_eq!(text(&refused, "status"), "failed", "{refused}");
        // Đường xuất riêng của module không còn.
        let (status, _) = send(&app, "ada", "GET", "/keywords/export", "", None).await;
        assert!(status == StatusCode::NOT_FOUND || status == StatusCode::METHOD_NOT_ALLOWED);
    })
    .await
    .unwrap();
}

/// Trần 500 từ giữ được cả khi nhiều người thêm cùng lúc, và cùng một từ thì đúng một người thắng.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tran_so_tu_khi_them_dong_thoi() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let csv: String = (0..497).map(|n| format!("từ số {n}\n")).collect();
        let body = json!({"csv": format!("phrase\n{csv}")});
        ok(&app, "ada", "POST", "/keywords/import", Some(body)).await;
        let add = async |phrase: String| {
            send(&app, "ada", "POST", "/keywords", "", Some(json!({"phrase": phrase}))).await.0
        };
        let same = tokio::join!(add("một từ".into()), add("MOT TU".into()), add("một  từ".into()));
        let same = [same.0, same.1, same.2];
        assert_eq!(
            same.iter().filter(|status| **status == StatusCode::CREATED).count(),
            1,
            "{same:?}"
        );
        let many =
            tokio::join!(add("a1".into()), add("a2".into()), add("a3".into()), add("a4".into()));
        let many = [many.0, many.1, many.2, many.3];
        assert_eq!(
            many.iter().filter(|status| **status == StatusCode::CREATED).count(),
            2,
            "{many:?}"
        );
        let too_many = json!({"csv": "phrase\nthêm nữa"});
        let (status, answer) =
            send(&app, "ada", "POST", "/keywords/import", "", Some(too_many)).await;
        assert_eq!(
            (status, text(&answer, "code")),
            (StatusCode::CONFLICT, "moderation.keywords_full")
        );
    })
    .await
    .unwrap();
}

/// Khách đang có hơn 500 từ (gộp khách ở bản trước để lại): file chỉ sửa từ đã có vẫn nhập được, để còn đường bớt; file thêm từ mới thì không.
#[tokio::test]
async fn qua_tran_van_sua_duoc_bang_file() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let tenant = app.default_tenant();
        let now = autoxide_kernel::time::Timestamp::now();
        let rows = (0..501).map(|n| {
            let phrase = format!("tu so {n}");
            crate::entity::KeywordRow {
                id: crate::ids::of("moderation_keyword", &phrase),
                tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
                phrase_key: phrase.clone(),
                phrase,
                group_code: None,
                match_accents: false,
                except_phrases: "[]".to_owned(),
                enabled: true,
                created_at: now,
                updated_at: now,
            }
        });
        let write = tenant.db().begin_write().await.unwrap();
        write.insert_many(rows).exec().await.unwrap();
        write.commit().await.unwrap();
        let import = async |csv: &str| {
            let body = Some(json!({"csv": csv}));
            send(&app, "ada", "POST", "/keywords/import", "", body).await
        };
        let (status, answer) = import("phrase,enabled\ntừ số 1,no").await;
        assert_eq!((status, &answer["data"]["changed"]), (StatusCode::OK, &json!(1)), "{answer}");
        let (status, answer) = import("phrase,enabled\ntừ số 2,no\ntừ mới,yes").await;
        assert_eq!(status, StatusCode::CONFLICT, "{answer}");
        assert_eq!(text(&answer, "code"), "moderation.keywords_full");
    })
    .await
    .unwrap();
}
