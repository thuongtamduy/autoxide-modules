//! Dữ liệu cá nhân: xuất, xoá theo tài khoản, email, số điện thoại, ID hồ sơ, qua đúng sổ mà `auth` và `privacy` của core gọi; cả khi module bị tắt.

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{Subject, USER_DELETED};

use super::*;
use crate::entity::{Address, Contact, Customer, Merged, Note};
use crate::people::People;

const PHONE: &str = "+84912345678";

async fn of_account(app: &TestApp, user: u128) -> Value {
    let tenant = app.default_tenant();
    let all = app.modules().personal_data().export(&tenant, Uuid::from_u128(user)).await.unwrap();
    all["customers"].clone()
}

async fn of_subject(app: &TestApp, subject: &Subject) -> Value {
    let tenant = app.default_tenant();
    app.modules().personal_data().subjects().export(&tenant, subject).await.unwrap()["customers"]
        .clone()
}

async fn erase(app: &TestApp, subject: &Subject) {
    let tenant = app.default_tenant();
    // Hai lần: lần sau không còn gì vẫn phải xong.
    for _ in 0..2 {
        app.modules().personal_data().subjects().erase(&tenant, subject).await.unwrap();
    }
}

/// Tài khoản bị xoá. Event có thể tới hai lần.
async fn user_deleted(app: &TestApp, user: u128) {
    let payload = json!({"before": {"id": Uuid::from_u128(user)}, "after": null});
    let event = Delivered::new(app.default_tenant(), "auth", USER_DELETED, payload);
    for _ in 0..2 {
        People { outbox: None, secrets: None }.handle(&event).await.unwrap();
    }
}

fn email(address: &str) -> Subject {
    Subject::Email(address.to_owned())
}

/// Hồ sơ của nhân viên tạo cho Ada, đủ mọi thứ; hồ sơ Lan tự tạo gõ đúng email của Ada, có địa chỉ gửi quà cho số của Ada.
async fn world(app: &TestApp) -> (String, String) {
    let ada = json!({"name": "Ada", "email": "ada@example.com", "phone": PHONE, "birth_date": "1990-12-31"});
    let ada = customer(app, "boss", ada).await;
    ok(app, "POST", &format!("/{ada}/addresses"), "boss", Some(address("Nha Ada"))).await;
    ok(app, "POST", &format!("/{ada}/notes"), "boss", Some(json!({"body": "Khó tính"}))).await;
    let lan = json!({"name": "Lan", "email": "ada@example.com", "phone": "0987654321"});
    let lan = text(&ok(app, "PATCH", "/me", "lan", Some(lan)).await["id"]);
    ok(app, "POST", "/me/addresses", "lan", Some(address("Nha Lan"))).await;
    let mut gift = address("Qua cho Ada");
    gift["recipient_phone"] = json!(PHONE);
    ok(app, "POST", "/me/addresses", "lan", Some(gift)).await;
    ok(app, "POST", &format!("/{lan}/notes"), "boss", Some(json!({"body": "NOIBO"}))).await;
    (ada, lan)
}

#[tokio::test]
async fn theo_email_khong_dung_so_dia_chi_cua_tai_khoan_khac() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let (ada, lan) = world(&app).await;
        let data = of_subject(&app, &email(" ADA@example.com ")).await;
        assert_eq!(data["profiles"].as_array().unwrap().len(), 1);
        let whole = &data["profiles"][0];
        assert_eq!((&whole["id"], &whole["birth_date"]), (&json!(ada), &json!("1990-12-31")));
        assert_eq!(whole["addresses"][0]["line"], "Nha Ada");
        assert_eq!(
            whole["notes"][0]["body"], "Khó tính",
            "staff review it before it is handed over"
        );
        // Tài khoản gõ email này: chỉ nói hồ sơ nào, không đưa gì của Lan.
        assert_eq!(data["named_in_accounts"], json!([{"customer_id": lan, "matched": "email"}]));
        assert!(
            !data.to_string().contains("Nha Lan") && !data.to_string().contains("NOIBO"),
            "{data}"
        );

        erase(&app, &email("ada@example.com")).await;
        let left = rows::<Customer>(&app).await;
        assert_eq!(left.len(), 1);
        assert_eq!((left[0].name.as_str(), &left[0].email), ("Lan", &None));
        assert!(left[0].duplicate_since.is_none() && !left[0].search_text.contains("ada"));
        assert_eq!(rows::<Address>(&app).await.len(), 2, "the address book of Lan stays");
        assert_eq!(rows::<Note>(&app).await.len(), 1);
        let held: Vec<Contact> =
            app.default_tenant().db().read_latest().find().all().await.unwrap();
        assert!(held.len() == 1 && held[0].customer_id == uuid(&lan));
        assert!(of_subject(&app, &email("ada@example.com")).await.is_null());
        let events = super::customers::kit::events(&app, "customers_events").await;
        assert!(events.iter().any(
            |(name, payload)| name == "customers.customer_deleted" && payload.contains("true")
        ));
        assert!(events.iter().all(|(_, payload)| !payload.contains("example.com")));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn theo_so_dien_thoai_ca_nguoi_nhan_qua() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        world(&app).await;
        let phone = Subject::Phone(PHONE.to_owned());
        let data = of_subject(&app, &phone).await;
        assert_eq!(data["profiles"].as_array().unwrap().len(), 1);
        assert_eq!(data["recipient_of"].as_array().unwrap().len(), 1);
        assert_eq!(data["recipient_of"][0]["line"], "Qua cho Ada");
        erase(&app, &phone).await;
        let lines: Vec<String> =
            rows::<Address>(&app).await.into_iter().map(|row| row.line).collect();
        assert_eq!(lines, ["Nha Lan"]);
        assert_eq!(rows::<Customer>(&app).await.len(), 1);
        // Số của chính tài khoản: gỡ số, không gỡ gì khác.
        erase(&app, &Subject::Phone("+84987654321".to_owned())).await;
        assert_eq!(rows::<Customer>(&app).await[0].phone, None);
        assert_eq!(rows::<Address>(&app).await.len(), 1);
    })
    .await
    .unwrap();
}

/// Theo ID hồ sơ: trọn vẹn, kể cả hồ sơ có tài khoản, và ID của hồ sơ đã gộp dẫn tới hồ sơ còn lại.
#[tokio::test]
async fn theo_id_ho_so_ke_ca_id_da_gop() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let [kept, gone] = [
            customer(&app, "boss", json!({"name": "A"})).await,
            customer(&app, "boss", json!({"name": "B"})).await,
        ];
        let body = json!({"source_id": gone, "source_version": "*"});
        let uri = format!("{API}/{kept}/merge");
        let merged =
            app.post(&uri).token("boss").header("if-match", "*").json(body).send().await.unwrap();
        assert_eq!(merged.status_code(), StatusCode::OK);
        let old = Subject::Contact(uuid(&gone));
        assert_eq!(of_subject(&app, &old).await["profiles"][0]["id"], json!(kept));
        erase(&app, &old).await;
        assert!(rows::<Customer>(&app).await.is_empty() && rows::<Merged>(&app).await.is_empty());
        assert!(of_subject(&app, &Subject::Contact(Uuid::now_v7())).await.is_null());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn theo_tai_khoan() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let (ada, _) = world(&app).await;
        let data = of_account(&app, 0x1a).await;
        let profile = &data["profile"];
        assert_eq!(
            (&profile["name"], &profile["addresses"][0]["line"]),
            (&json!("Lan"), &json!("Nha Lan"))
        );
        // Người mua tải bản này thẳng về máy: phần nội bộ không có trong đó, và bản xuất nói rõ điều ấy, có hay không cũng nói như nhau.
        assert_eq!(
            profile["left_out"],
            json!(["status", "group", "labels", "notes", "loyalty_notes"])
        );
        for internal in ["status", "group", "labels", "notes", "notes_count"] {
            assert!(profile.get(internal).is_none(), "{internal}");
        }
        assert!(!data.to_string().contains("NOIBO"), "{data}");
        assert_eq!(
            of_account(&app, 1).await,
            json!({"profile": null, "notes_written": 2, "loyalty_changes_made": 0})
        );

        for user in [0x1a_u128, 1] {
            user_deleted(&app, user).await;
        }
        let left = rows::<Customer>(&app).await;
        assert!(left.len() == 1 && left[0].id == uuid(&ada));
        assert_eq!(rows::<Address>(&app).await.len(), 1);
        let notes = rows::<Note>(&app).await;
        assert!(
            notes.len() == 1 && notes[0].author_id.is_none(),
            "the note stays, without its author"
        );
    })
    .await
    .unwrap();
}

/// Module rỗng mang tên một module của core mà `customers` khai phụ thuộc: có module đang TẮT thì kernel kiểm đủ phụ thuộc.
struct Stub(&'static str);

impl Module for Stub {
    fn manifest(&self) -> Manifest {
        Manifest::new(self.0, "Stand-in for a module of the core.")
    }

    fn start(&mut self, _: &mut StartContext<'_>) -> Result<(), Error> {
        Ok(())
    }
}

/// Module bị tắt vẫn xuất và xoá.
#[tokio::test]
async fn module_tat_van_lam_du() {
    TestDatabase::run(async |test| {
        {
            let app = shop(test).await;
            world(&app).await;
        }
        let app = TestApp::builder(test).module(Stub("auth")).module(Stub("address"));
        let app = app.module_turned_off(crate::module()).build().await.unwrap();
        assert!(app.personal_data_modules().unwrap().contains(&"customers"));
        assert!(app.subject_data_modules().unwrap().contains(&"customers"));
        assert_eq!(of_account(&app, 0x1a).await["profile"]["name"], "Lan");
        erase(&app, &email("ada@example.com")).await;
        assert_eq!(rows::<Customer>(&app).await.len(), 1);
        user_deleted(&app, 0x1a).await;
        assert!(rows::<Customer>(&app).await.is_empty() && rows::<Address>(&app).await.is_empty());
    })
    .await
    .unwrap();
}

/// Chủ hồ sơ và người viết ghi chú được nêu cho lượt quét mỗi đêm của `privacy`, thôi nêu khi đã xoá. Người không có tài khoản thì không: nêu ID hồ sơ là mọi module xoá dữ liệu của một khách đang có thật.
#[tokio::test]
async fn neu_moi_nguoi_con_dau() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        world(&app).await;
        let (people, tenant) = (People { outbox: None, secrets: None }, app.default_tenant());
        let listed = modules_common::people_check::listed(&people, &tenant).await.unwrap();
        let read = tenant.db().read_latest();
        let rows = read.find::<Customer>().all().await.unwrap();
        let accounts: Vec<Uuid> = rows.iter().filter_map(|row| row.user_id).collect();
        assert_eq!(
            (rows.len(), accounts.len(), listed.len()),
            (2, 1, 2),
            "chủ hồ sơ và người viết ghi chú"
        );
        assert!(listed.contains(&accounts[0]) && rows.iter().all(|row| !listed.contains(&row.id)));
        // Hồ sơ của người bị xoá thì mất hẳn: thử nó trước, hồ sơ còn lại là của người không có tài khoản.
        modules_common::person_marks!(people, tenant, [Note[ID] AUTHOR_ID]);
        let write = tenant.db().begin_write().await.unwrap();
        let user = Uuid::now_v7();
        write.update::<Customer>().set(Customer::USER_ID, Some(user)).exec().await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(modules_common::people_check::listed(&people, &tenant).await.unwrap(), [user]);
    })
    .await
    .unwrap();
}
