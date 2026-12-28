//! Tuổi và số giấy tờ của hội viên: hỏi đủ thứ luật đòi, giữ ít nhất có thể, và số giấy tờ không bao giờ nằm ở dạng đọc được.

use autoxide_kernel::privacy::Subject;
use autoxide_kernel::secret::{SecretKey, is_sealed};

use super::moving::world;
use super::*;

const NUMBER: &str = "001090000123";

async fn row(club: &Club, id: Uuid) -> Member {
    let read = club.here.db().read_latest();
    let find = read.find::<Member>().filter(Member::CUSTOMER_ID.eq(id));
    find.one().await.unwrap().unwrap()
}

/// Số giấy tờ trong bản xuất theo ID hồ sơ.
async fn exported(club: &Club, id: Uuid) -> Value {
    let people = club.modules().personal_data();
    let data = people.subjects().export(&club.here, &Subject::Contact(id)).await.unwrap();
    data["customers"]["profiles"][0]["loyalty"]["identity_number"].clone()
}

async fn collects(club: &Club, on: bool) {
    let uri = "/api/v1/kernel/settings/customers.collect_identity_number";
    let value = json!({"value": on.to_string()});
    let sent = club.put(uri).token("owner").json(value).send().await.unwrap();
    assert!(sent.status_code().is_success());
}

/// Khai theo `change`; `null` thì bỏ trường.
fn says(change: Value) -> Option<Value> {
    let mut body = joins();
    for (name, value) in change.as_object().unwrap() {
        body[name] = value.clone();
    }
    body.as_object_mut().unwrap().retain(|_, value| !value.is_null());
    Some(body)
}

/// Thu sẵn, bắt buộc khi tham gia; giữ dạng mã hoá, hiện bốn ký tự cuối, xuất ra được cho chính họ, mất khi rời. Tắt thì không nhận.
#[tokio::test]
async fn so_giay_to_ma_hoa() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = uuid(&customer(&club, "boss", json!({"name": "Ada"})).await);
        let uri = format!("/{ada}/membership");
        let shown = ok(&club, "GET", "/public/loyalty", "", None).await;
        let needs = (&shown["identity_number_required"], &shown["min_age"]);
        assert_eq!(needs, (&json!(true), &json!(16)));
        let without = refused(&club, "POST", &uri, "boss", says(json!({"identity_number": null})));
        assert_eq!(without.await.2, ["identity_number:required"]);
        let wrong = says(json!({"identity_number": "12 34"}));
        assert_eq!(refused(&club, "POST", &uri, "boss", wrong).await.2, ["identity_number:format"]);
        let seen =
            ok(&club, "POST", &uri, "boss", says(json!({"identity_number": "001 090-000123"})))
                .await;
        assert_eq!(seen["identity_number_end"], "0123");
        assert_eq!(seen["identity_number_missing"], false);
        assert!(!seen.to_string().contains(NUMBER));
        let kept = row(&club, ada).await;
        assert!(is_sealed(kept.identity_number.as_deref().unwrap()));
        assert_eq!(exported(&club, ada).await, NUMBER);
        // Gửi lại số khác thì thay; không gửi thì giữ.
        ok(&club, "POST", &uri, "boss", says(json!({"identity_number": "B1234567"}))).await;
        ok(&club, "POST", &uri, "boss", says(json!({"identity_number": null}))).await;
        assert_eq!(exported(&club, ada).await, "B1234567");
        let (status, _) = call(&club, "DELETE", &uri, "boss", None).await;
        assert_eq!(status.as_u16(), 204);
        let kept = row(&club, ada).await;
        assert_eq!((kept.identity_number, kept.identity_end, kept.adult_on), (None, None, None));
        collects(&club, false).await;
        let off = refused(&club, "POST", &uri, "boss", says(json!({}))).await;
        assert_eq!(off.2, ["identity_number:not_collected"]);
        let seen = ok(&club, "POST", &uri, "boss", says(json!({"identity_number": null}))).await;
        assert_eq!(seen["identity_number_missing"], false);
        // Bật lại: người tham gia lúc tắt vẫn là hội viên, trang web biết để hỏi thêm.
        collects(&club, true).await;
        assert_eq!(club.seen(ada).await["identity_number_missing"], true);
    })
    .await
    .unwrap();
}

/// Bản mã hoá buộc vào ID khách và khách thuê: gộp hồ sơ, tách rồi gộp khách thuê thì vẫn mở được. Module tắt vẫn xuất được.
#[tokio::test]
async fn so_giay_to_qua_gop_va_tach() {
    TestDatabase::run(async |test| {
        let mut world = world(test).await;
        let place = json!({"name": "Ada", "org_id": world.north.as_uuid()});
        let mut merged = Vec::new();
        // Đích chưa tham gia; đích tham gia mà chưa có số; đích đã có số của mình.
        for (joined, own, expected) in
            [(false, None, NUMBER), (true, None, NUMBER), (true, Some("B1234567"), "B1234567")]
        {
            let club = &world.club;
            let source = world.member_at("Ada", world.north).await;
            let target = uuid(&customer(club, "boss", place.clone()).await);
            if joined {
                let number = json!({"identity_number": own.unwrap_or("C0000000")});
                ok(club, "POST", &format!("/{target}/membership"), "boss", says(number)).await;
                if own.is_none() {
                    let write = club.here.db().begin_write().await.unwrap();
                    let update = write.update::<Member>().set(Member::IDENTITY_NUMBER, None);
                    let update = update.set(Member::IDENTITY_END, None);
                    update.filter(Member::CUSTOMER_ID.eq(target)).exec().await.unwrap();
                    write.commit().await.unwrap();
                }
            }
            let body = json!({"source_id": source, "source_version": "*"});
            let merge = club.post(&format!("{API}/{target}/merge")).token("boss");
            let sent = merge.header("if-match", "*").json(body).send().await.unwrap();
            assert!(sent.status_code().is_success(), "{}", sent.text());
            assert_eq!(exported(club, target).await, expected, "{joined} {own:?}");
            let end = &expected[expected.len() - 4..];
            assert_eq!(club.seen(target).await["identity_number_end"], end);
            merged.push((target, expected));
        }
        world.split().await;
        for (target, expected) in &merged {
            assert_eq!(exported(&world.club, *target).await, *expected);
        }
        world.merge_back(&[]).await;
        let club = &world.club;
        for (target, expected) in merged {
            assert_eq!(exported(club, target).await, expected);
            // Module tắt: phần ngủ chỉ có khoá của kernel.
            let secrets = club.api::<SecretKey>();
            let whole = crate::loyalty::people::whole(&club.here, target, true, secrets.as_deref());
            assert_eq!(whole.await.unwrap()["identity_number"], expected);
            assert!(crate::loyalty::people::whole(&club.here, target, true, None).await.is_err());
        }
    })
    .await
    .unwrap();
}

/// Dưới 16 tuổi thì chưa vào được, và không để lại gì về họ. Ngày sinh không giữ, trừ mốc 18 tuổi của người chưa tới.
#[tokio::test]
async fn hoi_tuoi_truoc_khi_tham_gia() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        ok(&club, "PATCH", "/me", "lan", Some(json!({"name": "Lan"}))).await;
        let uri = "/me/membership";
        // Hôm nay là 20/8/2026.
        for (born, problem) in [
            (Value::Null, "birth_date:required"),
            (json!("2010-08-21"), "birth_date:child"),
            (json!("2030-01-01"), "birth_date:date"),
        ] {
            let found = refused(&club, "POST", uri, "lan", says(json!({"birth_date": born}))).await;
            assert_eq!((found.0, found.2), (422, vec![problem.to_owned()]));
        }
        let read = club.here.db().read_latest();
        assert_eq!(read.find::<Member>().count().await.unwrap(), 0);
        let teen = ok(&club, "POST", uri, "lan", says(json!({"birth_date": "2010-08-20"}))).await;
        assert_eq!(teen["adult"], false);
        let lan = uuid(&text(&teen["customer_id"]));
        assert_eq!(row(&club, lan).await.adult_on, Date::new(2028, 8, 20));
        // Tự khai lại cho lớn hơn thì không đổi; nhân viên sửa được.
        ok(&club, "POST", uri, "lan", says(json!({"birth_date": "1990-01-01"}))).await;
        assert_eq!(club.seen(lan).await["adult"], false);
        let sent = says(json!({"birth_date": "1990-01-01"}));
        let seen = ok(&club, "POST", &format!("/{lan}/membership"), "boss", sent).await;
        assert_eq!(seen["adult"], true);
        assert_eq!(row(&club, lan).await.adult_on, Date::new(2026, 8, 20));
        // Không có gì mang ngày sinh trong bản xuất hay hồ sơ.
        let people = club.modules().personal_data();
        let data = people.export(&club.here, Uuid::from_u128(0x1a)).await.unwrap();
        assert!(!format!("{data:?}").contains("1990-01-01"), "{data:?}");
    })
    .await
    .unwrap();
}

/// Bia: chỉ người đã biết là đủ 18 tuổi được tích điểm và trả bằng điểm; tới sinh nhật thì được. Hàng khác thì ai cũng như ai.
#[tokio::test]
async fn bia_chi_cho_nguoi_du_18_tuoi() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let born = async |date: &str| {
            let id = customer(&club, "boss", json!({"name": date})).await;
            let sent = says(json!({"birth_date": date}));
            ok(&club, "POST", &format!("/{id}/membership"), "boss", sent).await;
            uuid(&id)
        };
        let beer = (100_000, 100_000, vec!["beer".to_owned(), "label-06".to_owned()]);
        let (adult, teen) = (born("1990-01-01").await, born("2008-09-10").await);
        // Người sang từ hệ thống cũ: chưa ai hỏi tuổi.
        let old = uuid(&customer(&club, "boss", json!({"name": "Cũ"})).await);
        let file = json!({"csv": format!("customer,points\n{old},100"), "key": "k", "note": "x", "enrol": true});
        let unasked = refused(&club, "POST", "/points/import", "boss", Some(file.clone())).await;
        assert_eq!(unasked.2, ["ages_checked:required"]);
        let mut sure = file;
        sure["ages_checked"] = json!(true);
        ok(&club, "POST", "/points/import", "boss", Some(sure)).await;
        assert_eq!(club.seen(old).await["adult"], Value::Null);
        for id in [adult, teen] {
            club.gives(id, 100).await;
        }
        let pays = async |id: Uuid| {
            let both = [beer.clone(), goods(100_000)];
            club.price(id, 0, &both, true).await.unwrap().unwrap().usable_minor
        };
        assert_eq!([pays(adult).await, pays(teen).await, pays(old).await], [10_000; 3]);
        let only = async |id: Uuid| {
            let offer = club.price(id, 0, std::slice::from_ref(&beer), true).await.unwrap();
            offer.unwrap().usable_minor
        };
        assert_eq!([only(adult).await, only(teen).await, only(old).await], [10_000, 0, 0]);
        let mut early = Vec::new();
        for id in [adult, teen, old] {
            let order = club.places(id, &[beer.clone(), goods(50_000)], 0).await.unwrap();
            early.push(order);
        }
        // Qua sinh nhật: đơn đặt từ trước vẫn theo tuổi lúc đặt.
        club.morning_of("2026-09-10").await;
        for order in early {
            club.completes(order).await;
        }
        assert_eq!(club.points(adult).await, 115);
        assert_eq!((club.points(teen).await, club.points(old).await), (105, 105));
        assert_eq!(only(teen).await, 10_500);
        let order = club.places(teen, std::slice::from_ref(&beer), 0).await.unwrap();
        club.completes(order).await;
        assert_eq!(club.points(teen).await, 115);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Danh sách hội viên không khoe điểm vừa quá hạn mà lượt đầu ngày chưa bỏ: cùng con số như khi xem từng người.
#[tokio::test]
async fn danh_sach_khong_tinh_diem_qua_han() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        club.gives(ada, 40).await;
        club.clock().set(at("2026-10-05T03:00:00Z"));
        club.gives(ada, 5).await;
        // 31/8/2027 là ngày cuối của 40 điểm đầu; việc đầu ngày 01/9 chưa chạy.
        club.clock().set(at("2027-08-31T17:10:00Z"));
        let listed = ok(&club, "GET", "/members", "boss", None).await;
        assert_eq!((&listed[0]["points"], club.points(ada).await), (&json!(5), 5));
    })
    .await
    .unwrap();
}
