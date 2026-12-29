//! Chữ tự do trong sổ lệnh ẩn (`restrictions_clean.rs`): giữ khi có yêu cầu xoá dữ liệu, tự xoá khi hết hạn, phần còn lại của sổ ở lại tới hạn
//! riêng; đi qua tách / gộp khách; bản xuất nói rõ. Đồng hồ cố định, chạy theo lịch thật của core, trên SQLite và PostgreSQL.

use autoxide_kernel::privacy::Subject;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::org_tests::{call, id, made, publish};
use crate::relocation_tests::{World, draft};
use crate::restrictions_public_tests::app;

/// Người khiếu nại, ở mọi ô chữ gõ tay.
const NAME: &str = "Nguyễn Khiếu Nại";
/// Ô nào của dòng sổ là chữ gõ tay.
const TYPED: [&str; 6] =
    ["basis", "reference", "note", "lift_reason", "lift_basis", "erase_reason"];

fn day(year: i16, month: i8, day: i8) -> Timestamp {
    Timestamp::from_utc(year, month, day, 8, 0, 0).unwrap()
}

/// Mọi job tới giờ, trên mọi database.
async fn run(app: &TestApp) {
    while app.run_jobs().await.unwrap() > 0 {}
}

/// Ẩn mục `entry`, mọi ô chữ nêu tên người khiếu nại.
async fn hide(app: &TestApp, who: &str, entry: &str, source: &str) -> String {
    let ask = json!({
        "source": source, "reason": "defamation", "channel": "document", "basis": NAME, "authority": NAME,
        "reference": NAME, "note": NAME,
    });
    id(&made(app, &format!("/entries/{entry}/restrictions"), who, ask).await["restriction"])
}

async fn show(app: &TestApp, who: &str, order: &str) {
    let why = json!({"lift_reason": NAME, "lift_basis": NAME});
    made(app, &format!("/restrictions/{order}/lift"), who, why).await;
}

/// Dòng sổ `order`, `None` khi không còn.
async fn row(app: &TestApp, who: &str, order: &str) -> Option<Value> {
    let (status, body) = call(app, "GET", &format!("/restrictions/{order}"), who, None).await;
    if status == StatusCode::NOT_FOUND {
        return None;
    }
    assert_eq!(status, StatusCode::OK, "{body}");
    Some(body["data"].clone())
}

/// Dòng sổ đã mất hết chữ gõ tay; mọi thứ khác y như `before`.
fn assert_text_gone(after: &Value, before: &Value) {
    assert!(!after["restriction"].to_string().contains(NAME), "{after}");
    let mut expected = before.clone();
    let row = expected["restriction"].as_object_mut().unwrap();
    for cell in TYPED {
        row.insert(cell.to_owned(), Value::Null);
    }
    row.insert("basis".to_owned(), json!(""));
    row.insert("text_erased".to_owned(), json!(true));
    if row["source"] != "authority" {
        row.insert("authority".to_owned(), Value::Null);
    }
    assert_eq!(after, &expected);
}

#[tokio::test]
async fn chu_tu_xoa_dung_han_phan_con_lai_o_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(day(2031, 1, 15));
        let mut orders = Vec::new();
        for (slug, source) in [
            ("khieu-nai", "complaint"),
            ("co-quan", "authority"),
            ("xoa-som", "complaint"),
            ("con-an", "complaint"),
        ] {
            let new = json!({"kind": "post", "locale": "vi", "title": slug, "slug": slug});
            let post = id(&made(&app, "/entries", "ada", new).await);
            publish(&app, "ada", &post).await;
            orders.push(hide(&app, "ada", &post, source).await);
        }
        let [complaint, authority, early, active] = &orders[..] else { unreachable!() };
        // Hạn đếm từ lúc GỠ ẨN, không phải từ lúc ẩn.
        app.clock().set(day(2032, 6, 10));
        for order in [complaint, authority, early] {
            show(&app, "ada", order).await;
        }
        run(&app).await;
        app.clock().set(day(2032, 9, 10));
        let why = Some(json!({"erase_reason": NAME}));
        let erase = format!("/restrictions/{early}/erase-content");
        assert_eq!(call(&app, "POST", &erase, "ada", why).await.0, StatusCode::OK);
        let before = [
            row(&app, "ada", complaint).await.unwrap(),
            row(&app, "ada", authority).await.unwrap(),
            row(&app, "ada", active).await.unwrap(),
        ];
        // Xoá nguyên văn theo yêu cầu không đụng chữ của hồ sơ.
        let kept = row(&app, "ada", early).await.unwrap();
        for cell in TYPED {
            assert_eq!(kept["restriction"][cell], NAME, "{cell}: {kept}");
        }

        // Còn một ngày: chưa xoá gì.
        app.clock().set(day(2033, 6, 9));
        run(&app).await;
        for (order, before) in [complaint, authority, active].into_iter().zip(&before) {
            assert_eq!(row(&app, "ada", order).await.as_ref(), Some(before));
        }

        app.clock().set(day(2033, 6, 11));
        run(&app).await;
        assert_text_gone(&row(&app, "ada", complaint).await.unwrap(), &before[0]);
        let of_authority = row(&app, "ada", authority).await.unwrap();
        assert_eq!(of_authority["restriction"]["authority"], NAME, "tên cơ quan là phần của sổ");
        // Lệnh chưa gỡ: hồ sơ còn dùng.
        assert_eq!(row(&app, "ada", active).await.as_ref(), Some(&before[2]));
        // Lý do xoá nguyên văn ghi muộn hơn ba tháng nên ở lại thêm ba tháng; các ô khác không chờ nó.
        let half = row(&app, "ada", early).await.unwrap();
        for cell in TYPED {
            let left = if cell == "erase_reason" { json!(NAME) } else { Value::Null };
            let left = if cell == "basis" { json!("") } else { left };
            assert_eq!(half["restriction"][cell], left, "{cell}: {half}");
        }
        app.clock().set(day(2033, 9, 11));
        run(&app).await;
        let done = row(&app, "ada", early).await.unwrap();
        assert!(!done.to_string().contains(NAME), "{done}");
        assert_ne!(done["restriction"]["content_erased_at"], Value::Null, "{done}");
        // Xoá chữ rồi vẫn xoá được nguyên văn còn lại.
        let why = Some(json!({"erase_reason": "Yêu cầu số 9"}));
        let erase = format!("/restrictions/{complaint}/erase-content");
        assert_eq!(call(&app, "POST", &erase, "ada", why).await.0, StatusCode::OK);

        // Hạn của cả sổ như cũ: 24 tháng.
        app.clock().set(day(2034, 6, 9));
        run(&app).await;
        assert!(row(&app, "ada", authority).await.is_some());
        app.clock().set(day(2034, 6, 11));
        run(&app).await;
        for order in [authority, early] {
            assert_eq!(row(&app, "ada", order).await, None);
        }
        // Nguyên văn của lệnh này bị xoá sớm mới chín tháng: dấu vết của việc đó ở lại cho đủ 12.
        assert!(row(&app, "ada", complaint).await.is_some());
        app.clock().set(day(2034, 9, 13));
        run(&app).await;
        assert_eq!(row(&app, "ada", complaint).await, None);
        assert_eq!(row(&app, "ada", active).await.as_ref(), Some(&before[2]));
    })
    .await
    .unwrap();
}

/// Sổ đi theo website: ở khách mới (database khác) hay sau khi gộp về, chữ vẫn tự xoá đúng hạn đếm từ lúc gỡ ẩn, không đếm lại từ đầu.
#[tokio::test]
async fn chu_tu_xoa_dung_han_qua_tach_va_gop() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        app.clock().set(day(2031, 1, 15));
        let mut orders = Vec::new();
        for (slug, unit) in [("mot", world.north), ("hai", world.north), ("o-lai", world.south)] {
            let post = draft(app, "boss", unit.as_uuid(), "post", slug).await;
            publish(app, "boss", &post).await;
            orders.push(hide(app, "boss", &post, "complaint").await);
        }
        let [first, second, stays] = &orders[..] else { unreachable!() };
        show(app, "boss", first).await;
        show(app, "boss", stays).await;
        app.clock().set(day(2031, 5, 15));
        show(app, "boss", second).await;
        let before = row(app, "boss", first).await.unwrap();
        let later = row(app, "boss", second).await.unwrap();

        app.clock().set(day(2031, 12, 1));
        world.split().await;
        assert_eq!(row(app, "north", first).await.as_ref(), Some(&before), "chữ đi theo");
        assert_eq!(row(app, "boss", first).await, None, "khách cũ không giữ bản nào");
        app.clock().set(day(2032, 1, 16));
        run(app).await;
        assert_text_gone(&row(app, "north", first).await.unwrap(), &before);
        assert_eq!(row(app, "north", second).await.as_ref(), Some(&later), "chưa tới hạn");
        let left = row(app, "boss", stays).await.unwrap();
        assert!(!left["restriction"].to_string().contains(NAME), "{left}");

        app.merge_tenant("acme-north", "acme", world.root).await.unwrap();
        assert_text_gone(&row(app, "boss", first).await.unwrap(), &before);
        assert_eq!(row(app, "boss", second).await.as_ref(), Some(&later), "chữ đi theo");
        app.clock().set(day(2032, 5, 16));
        run(app).await;
        assert_text_gone(&row(app, "boss", second).await.unwrap(), &later);
    })
    .await
    .unwrap();
}

/// Người khiếu nại đòi xoá: chữ của hồ sơ ở lại, bản xuất nói rõ vì sao. Sổ không còn chữ thì không nói gì.
/// Nguyên văn bị xoá sớm gần cuối hạn của sổ: ai xoá, vì sao vẫn còn đủ 12 tháng, rồi cả dòng mới đi.
#[tokio::test]
async fn dau_vet_xoa_som_con_du_han() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(day(2031, 1, 15));
        let mut orders = Vec::new();
        for slug in ["mot", "hai"] {
            let new = json!({"kind": "post", "locale": "vi", "title": "Bài", "slug": slug});
            let post = id(&made(&app, "/entries", "ada", new).await);
            publish(&app, "ada", &post).await;
            let order = hide(&app, "ada", &post, "complaint").await;
            show(&app, "ada", &order).await;
            orders.push(order);
        }
        app.clock().set(day(2032, 12, 20));
        run(&app).await;
        let uri = format!("/restrictions/{}/erase-content", orders[0]);
        let why = json!({"erase_reason": NAME});
        assert!(call(&app, "POST", &uri, "ada", Some(why)).await.0.is_success());
        app.clock().set(day(2033, 1, 17));
        run(&app).await;
        let kept = row(&app, "ada", &orders[0]).await.expect("việc xoá mới được 4 tuần");
        assert_eq!(kept["restriction"]["erase_reason"], json!(NAME));
        assert_eq!(row(&app, "ada", &orders[1]).await, None, "lệnh kia hết hạn thì đi");
        app.clock().set(day(2033, 12, 22));
        run(&app).await;
        assert_eq!(row(&app, "ada", &orders[0]).await, None);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn yeu_cau_xoa_khong_cham_chu_va_ban_xuat_noi_ro() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(day(2031, 1, 15));
        let tenant = app.default_tenant();
        let person = Subject::Email("khieu-nai@example.com".to_owned());
        let contact = Subject::Contact(Uuid::from_u128(7));
        let all = app.modules().personal_data();
        let people = all.subjects();
        let export = async |subject: &Subject| {
            people.export(&tenant, subject).await.unwrap()["content"].clone()
        };
        assert_eq!(export(&person).await, Value::Null, "không có sổ thì không giữ gì");

        let new = json!({"kind": "post", "locale": "vi", "title": "Bài", "slug": "bai"});
        let post = id(&made(&app, "/entries", "ada", new).await);
        publish(&app, "ada", &post).await;
        let order = hide(&app, "ada", &post, "complaint").await;
        show(&app, "ada", &order).await;
        let before = row(&app, "ada", &order).await.unwrap();
        for subject in [&person, &contact] {
            let found = export(subject).await;
            let why = found["kept_after_erasure"].as_str().unwrap();
            assert!(why.contains("erases them 12 months after"), "đúng hạn đang đặt: {why}");
            assert!(!found.to_string().contains(NAME), "không đưa chữ của hồ sơ ra: {found}");
            people.erase(&tenant, subject).await.unwrap();
        }
        assert_eq!(row(&app, "ada", &order).await, Some(before));

        // Tài khoản của người xử lý: lời giải thích nằm trong từng dòng. `privacy` của core đếm chữ ở cấp ngoài là dữ liệu còn giữ.
        let staff = all.export(&tenant, Uuid::from_u128(0xada)).await.unwrap()["content"].clone();
        assert!(staff["restrictions"][0]["kept_after_erasure"].is_string(), "{staff}");
        assert!(!staff.to_string().contains(NAME), "{staff}");
        let stranger = all.export(&tenant, Uuid::from_u128(0xbad)).await.unwrap();
        let empty = stranger["content"].as_object().unwrap().values();
        assert!(empty.clone().all(|part| part == &json!([])), "{stranger:?}");

        app.clock().advance(Duration::from_days(366));
        run(&app).await;
        assert_eq!(export(&person).await, Value::Null, "hết chữ thì không còn gì phải báo");
    })
    .await
    .unwrap();
}
