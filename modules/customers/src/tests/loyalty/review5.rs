//! Những chỗ lần kiểm độc lập thứ năm đã phá: email tự gõ của một tài khoản đã gỡ, tuổi khai lại, chương trình đã ngừng, quy tắc mới lấy bớt điều đã hứa.

use std::collections::HashMap;

use autoxide_kernel::privacy::Subject;

use super::merging::merge;
use super::moving::{World, world};
use super::*;
use crate::api::Customers;
use crate::duplicates::check;
use crate::entity::Customer;
use crate::loyalty::entity::Version;

pub(super) const MAIL: &str = "ada@example.com";

fn mail() -> Subject {
    Subject::Email(MAIL.to_owned())
}

/// Phần của module trong bản xuất theo email: (số hồ sơ trọn vẹn, các hồ sơ chỉ được nêu tên).
pub(super) async fn exported(club: &Club) -> (usize, Value) {
    let people = club.modules().personal_data();
    let mine = people.subjects().export(&club.here, &mail()).await.unwrap()["customers"].clone();
    (mine["profiles"].as_array().map_or(0, Vec::len), mine["named_in_accounts"].clone())
}

pub(super) async fn erases(club: &Club) {
    club.modules().personal_data().subjects().erase(&club.here, &mail()).await.unwrap();
}

pub(super) async fn detaches(club: &Club, id: Uuid) {
    let (status, body) = call(club, "DELETE", &format!("/{id}/account"), club.who, None).await;
    assert_eq!(status.as_u16(), 204, "{body}");
}

async fn row(club: &Club, id: Uuid) -> Member {
    let read = club.here.db().read_latest();
    read.find::<Member>().filter(Member::CUSTOMER_ID.eq(id)).one().await.unwrap().unwrap()
}

/// Ngân gõ email của Ada vào hồ sơ của mình ở nhánh Bắc, tham gia, có 500 điểm. Nhân viên tách nhánh rồi gỡ tài khoản.
async fn stranger(test: &TestDatabase, split: bool) -> (World, Uuid) {
    let mut world = world(test).await;
    let north = world.member_at("Ngân", world.north).await;
    let club = &world.club;
    ok(club, "PATCH", "/me", "ngan", Some(json!({"name": "Ngân"}))).await;
    let own = ok(club, "GET", "/me", "ngan", None).await;
    let body = json!({"source_id": own["id"], "source_version": "*", "account_verified": true});
    let sent = club.post(&format!("{API}/{north}/merge")).token("boss").header("if-match", "*");
    assert!(sent.json(body).send().await.unwrap().status_code().is_success());
    ok(club, "PATCH", "/me", "ngan", Some(json!({"email": MAIL}))).await;
    club.gives(north, 500).await;
    if split {
        world.split().await;
    }
    detaches(&world.club, north).await;
    (world, north)
}

/// Người có email thật không đọc, không xoá được hồ sơ của người từng gõ email đó, dù tài khoản đã gỡ, trước hay sau khi tách, và dù lượt kiểm sáng hay lệnh sửa tên đã chạy qua.
#[tokio::test]
async fn email_tu_go_cua_tai_khoan_da_go() {
    for split in [false, true] {
        TestDatabase::run(async |test| {
            let (world, north) = stranger(test, split).await;
            let club = &world.club;
            let named = json!([{"customer_id": north, "matched": "email"}]);
            assert_eq!(exported(club).await, (0, named.clone()));
            // Không việc nào dưới đây là "nhân viên đã kiểm email".
            check(&club.here).await.unwrap();
            let uri = format!("/{north}");
            ok(club, "PATCH", &uri, club.who, Some(json!({"name": "Ngân Lê"}))).await;
            assert_eq!(exported(club).await, (0, named));
            erases(club).await;
            let left = ok(club, "GET", &uri, club.who, None).await;
            assert_eq!((&left["name"], &left["email"]), (&json!("Ngân Lê"), &Value::Null));
            assert_eq!(club.points(north).await, 500);
            // Nhân viên ghi email thì hồ sơ là người đó.
            ok(club, "PATCH", &uri, club.who, Some(json!({"email": MAIL}))).await;
            assert_eq!(exported(club).await, (1, json!([])));
            erases(club).await;
            assert_eq!(refused(club, "GET", &uri, club.who, None).await.0, 404);
        })
        .await
        .unwrap();
    }
}

/// Nhân viên thêm Ada thật: email về hồ sơ của Ada, và chỉ hồ sơ đó là của Ada. Gộp hai hồ sơ thì phải nói đã kiểm.
#[tokio::test]
async fn nguoi_co_email_that() {
    TestDatabase::run(async |test| {
        let (world, north) = stranger(test, false).await;
        let club = &world.club;
        let ada = customer(club, "boss", json!({"name": "Ada", "email": MAIL})).await;
        let named = json!([{"customer_id": north, "matched": "email"}]);
        assert_eq!(exported(club).await, (1, named));
        let merge = async |checked: bool| {
            let body =
                json!({"source_id": north, "source_version": "*", "account_verified": checked});
            let sent = club.post(&format!("{API}/{ada}/merge")).token("boss");
            let sent = sent.header("if-match", "*").json(body).send().await.unwrap();
            let answer: Value = sent.json();
            (sent.status_code().as_u16(), answer["code"].clone())
        };
        assert_eq!(merge(false).await, (409, json!("customers.account_not_verified")));
        assert_eq!(merge(true).await.0, 200);
        assert_eq!(exported(club).await, (1, json!([])));
        assert_eq!(club.points(uuid(&ada)).await, 500);
    })
    .await
    .unwrap();
}

/// Lan khai 17 tuổi. Rời rồi vào lại, hay sửa hồ sơ, không làm Lan thành người lớn; nhân viên thì sửa được.
#[tokio::test]
async fn khai_lai_tuoi() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let with = |birth: &str| {
            let mut body = joins();
            body["birth_date"] = json!(birth);
            Some(body)
        };
        ok(&club, "PATCH", "/me", "lan", Some(json!({"name": "Lan"}))).await;
        let me = ok(&club, "POST", "/me/membership", "lan", with("2009-03-04")).await;
        let lan = uuid(&text(&me["customer_id"]));
        let grown = Some(Date::new(2027, 3, 4).unwrap());
        assert_eq!(row(&club, lan).await.adult_on, grown);
        for _ in 0..2 {
            assert_eq!(call(&club, "DELETE", "/me/membership", "lan", None).await.0.as_u16(), 204);
            assert_eq!(row(&club, lan).await.adult_on, grown);
            let again = ok(&club, "POST", "/me/membership", "lan", with("1990-01-01")).await;
            assert_eq!(again["adult"], false);
        }
        ok(&club, "PATCH", "/me", "lan", Some(json!({"birth_date": "1990-01-01"}))).await;
        assert_eq!(row(&club, lan).await.adult_on, grown);
        // Tự khai nhỏ hơn thì tin.
        ok(&club, "PATCH", "/me", "lan", Some(json!({"birth_date": "2010-03-04"}))).await;
        assert_eq!(row(&club, lan).await.adult_on, Some(Date::new(2028, 3, 4).unwrap()));
        let uri = format!("/{lan}");
        ok(&club, "PATCH", &uri, "boss", Some(json!({"birth_date": "1991-01-01"}))).await;
        assert_eq!(club.seen(lan).await["adult"], true);
        // Nhân viên ghi ngày sinh trẻ hơn: rời rồi vào lại, gửi ngày khác, thì vẫn là ngày nhân viên ghi.
        ok(&club, "PATCH", &uri, "boss", Some(json!({"birth_date": "2009-03-04"}))).await;
        assert_eq!(row(&club, lan).await.adult_on, grown);
        assert_eq!(call(&club, "DELETE", "/me/membership", "lan", None).await.0.as_u16(), 204);
        // Đủ tuổi rồi thì tuổi của người đã rời bị quên.
        club.morning_of("2027-03-04").await;
        assert_eq!(row(&club, lan).await.adult_on, None);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Người chưa từng tham gia mà nhân viên đã ghi ngày sinh: người mua gửi ngày khác thì tin bên nhỏ tuổi hơn. Gộp hồ sơ cũng vậy.
#[tokio::test]
async fn tuoi_o_ho_so_va_luc_gop() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let me = ok(&club, "PATCH", "/me", "lan", Some(json!({"name": "Lan"}))).await;
        let uri = format!("/{}", text(&me["id"]));
        ok(&club, "PATCH", &uri, "boss", Some(json!({"birth_date": "2009-03-04"}))).await;
        let me = ok(&club, "POST", "/me/membership", "lan", Some(joins())).await;
        assert_eq!(me["adult"], false);
        // Ada là hội viên người lớn; hồ sơ thứ hai của Ada ghi sinh năm 2009, và hồ sơ ở lại chưa có ngày sinh.
        let ada = club.member("Ada").await;
        let young = customer(&club, "boss", json!({"name": "Ada", "birth_date": "2009-03-04"}));
        let young = young.await;
        assert_eq!(club.seen(ada).await["adult"], true);
        let body = json!({"source_id": young, "source_version": "*"});
        let sent = club.post(&format!("{API}/{ada}/merge")).token("boss").header("if-match", "*");
        assert!(sent.json(body).send().await.unwrap().status_code().is_success());
        assert_eq!(club.seen(ada).await["adult"], false);
        // Chiều ngược lại: hội viên gộp vào hồ sơ có ngày sinh.
        let bob = club.member("Bob").await;
        let young = customer(&club, "boss", json!({"name": "Bob", "birth_date": "2009-03-04"}));
        let young = uuid(&young.await);
        let body = json!({"source_id": bob, "source_version": "*"});
        let sent = club.post(&format!("{API}/{young}/merge")).token("boss").header("if-match", "*");
        assert!(sent.json(body).send().await.unwrap().status_code().is_success());
        assert_eq!(club.seen(young).await["adult"], false);
        club.audit().await;
    })
    .await
    .unwrap();
}

async fn told(club: &Club, id: Uuid) -> crate::api::Customer {
    let known: HashMap<Uuid, _> =
        club.app.api::<dyn Customers>().unwrap().customers(&club.here, &[id]).await.unwrap();
    known[&id].clone()
}

/// Qua ngày kết thúc: hết giá theo hạng, không ai lên hạng; hạng đang có thì giữ tới hạn của nó rồi hết.
#[tokio::test]
async fn chuong_trinh_da_ngung() {
    TestDatabase::run(async |test| {
        let club = open(test).await;
        let list = Uuid::from_u128(0x601d);
        let body = rules(json!({
            "ends_on": "2026-08-31", "tier_keep_months": 1,
            "tiers": [{"name": "Đồng", "threshold": 0}, {"name": "Bạc", "threshold": 1_000_000, "price_list_id": list}, {"name": "Vàng", "threshold": 2_000_000, "price_list_id": list}],
        }));
        ok(&club, "POST", "/loyalty/versions", "boss", Some(body)).await;
        let (ada, bob) = (club.member("Ada").await, club.member("Bob").await);
        club.buys(ada, 1_500_000).await;
        club.buys(bob, 900_000).await;
        let waiting = club.places(bob, &[goods(5_000_000)], 0).await.unwrap();
        assert_eq!(told(&club, ada).await.price_list_id(), Some(list));
        assert_eq!(club.seen(ada).await["next_tier"]["name"], "Vàng");
        club.morning_of("2026-09-01").await;
        let seen = told(&club, ada).await;
        assert_eq!((seen.price_list_id(), seen.reward_price_list_id()), (None, None));
        assert_eq!(seen.tier.unwrap().name, "Bạc");
        club.buys(ada, 5_000_000).await;
        club.completes(waiting).await;
        club.morning_of("2026-09-02").await;
        let tiers = async |id: Uuid| {
            let seen = club.seen(id).await;
            (seen["tier"]["name"].clone(), seen["next_tier"].clone())
        };
        assert_eq!(tiers(ada).await, (json!("Bạc"), Value::Null));
        assert_eq!(tiers(bob).await, (json!("Đồng"), Value::Null));
        // Điểm của đơn đặt trước ngày kết thúc vẫn được tích.
        assert_eq!(club.points(bob).await, 90 + 500);
        // Có quy tắc mới thì xét lại trên mọi đơn trong kỳ.
        let next = ok(&club, "GET", "/loyalty/versions", "boss", None).await[0]["tiers"].clone();
        let next: Vec<Value> = next.as_array().unwrap().iter().map(|tier| {
            json!({"tier_id": tier["tier_id"], "name": tier["name"], "threshold": tier["threshold"], "price_list_id": tier["price_list_id"]})
        }).collect();
        let body = rules(json!({"starts_on": "2026-09-10", "worse_reason": null, "tiers": next}));
        ok(&club, "POST", "/loyalty/versions", "boss", Some(body)).await;
        club.morning_of("2026-09-10").await;
        assert_eq!((tiers(ada).await.0, tiers(bob).await.0), (json!("Vàng"), json!("Vàng")));
        assert_eq!(told(&club, bob).await.price_list_id(), Some(list));
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Nhóm hàng người này mua theo giá chung: rượu với mọi người, thêm bia với người chưa biết là đủ tuổi. Giá của NHÓM khách không phải khuyến mại nên không bị bớt.
#[tokio::test]
async fn hang_khong_co_gia_hang() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let gold = ok(&club, "GET", "/public/loyalty", "", None).await["tiers"][1].clone();
        let list = Some(Uuid::from_u128(0x601d));
        for (birth, beer) in [("1990-01-01", list), ("2009-03-04", None)] {
            let ada = uuid(&customer(&club, "boss", json!({"name": "Ada"})).await);
            let mut body = joins();
            body["birth_date"] = json!(birth);
            ok(&club, "POST", &format!("/{ada}/membership"), "boss", Some(body)).await;
            let give = json!({"tier_id": gold["tier_id"], "until": "2027-08-25", "note": "x"});
            ok(&club, "PUT", &format!("/{ada}/tier"), "boss", Some(give)).await;
            let list_for = async |groups: &[&str]| {
                let groups: Vec<String> = groups.iter().map(|one| (*one).to_owned()).collect();
                told(&club, ada).await.price_list_for(&groups)
            };
            assert_eq!(list_for(&[]).await, list);
            assert_eq!(list_for(&["label-07"]).await, None);
            assert_eq!(list_for(&["label-99", "label-07"]).await, None);
            assert_eq!(list_for(&["beer"]).await, beer);
            let own = Uuid::from_u128(0x5e11);
            let group = json!({"name": format!("Sỉ {birth}"), "price_list_id": own});
            let group = ok(&club, "POST", "/groups", "boss", Some(group)).await;
            let uri = format!("/groups/{}/members", text(&group["id"]));
            ok(&club, "POST", &uri, "boss", Some(json!({"add": [ada]}))).await;
            assert_eq!(list_for(&["label-07"]).await, Some(own));
        }
    })
    .await
    .unwrap();
}

/// Quy tắc đang chạy với hai hạng; trả các hạng ấy, để bộ sau nối tiếp.
pub(super) async fn promised(test: &TestDatabase) -> (Club, Vec<Value>) {
    let club = open(test).await;
    let body = rules(json!({"ends_on": "2026-12-31", "worse_reason": null}));
    let made = ok(&club, "POST", "/loyalty/versions", "boss", Some(body)).await;
    let tiers = kept(&made);
    (club, tiers)
}

/// Các hạng của bộ `made`, để gửi lại ở bộ sau: cùng `tier_id` thì là cùng hạng.
pub(super) fn kept(made: &Value) -> Vec<Value> {
    let tiers = made["tiers"].as_array().unwrap().iter();
    let tiers = tiers.map(|tier| {
        json!({"tier_id": tier["tier_id"], "name": tier["name"], "threshold": tier["threshold"],
            "earn_percent": tier["earn_percent"], "price_list_id": tier["price_list_id"],
            "benefits": tier["benefits"]})
    });
    tiers.collect()
}

pub(super) fn next(tiers: &[Value], change: Value) -> Value {
    let mut body = rules(json!({
        "starts_on": "2026-09-01", "ends_on": "2026-12-31", "worse_reason": null, "tiers": tiers,
    }));
    for (name, value) in change.as_object().unwrap() {
        body[name] = value.clone();
    }
    body
}

/// Từng cách lấy bớt bị từ chối đúng ở trường đó; nói lý do thì được, và lý do nằm lại. Tốt hơn hay bằng thì không hỏi gì.
#[tokio::test]
async fn quy_tac_moi_khong_lay_bot() {
    TestDatabase::run(async |test| {
        let (club, tiers) = promised(test).await;
        let post = |body: Value| refused(&club, "POST", "/loyalty/versions", "boss", Some(body));
        let changed = |at: usize, field: &str, value: Value| {
            let mut tiers = tiers.clone();
            tiers[at][field] = value;
            json!({ "tiers": tiers })
        };
        // Hạng mới chen lên trên mà kém hạng dưới: ai chi tiêu tới đó thì mất phần đang có.
        let above = |percent: i64| {
            let mut above = tiers[1].clone();
            above["tier_id"] = Value::Null;
            above["name"] = json!("Bạch kim");
            above["threshold"] = json!(9_000_000_000_i64);
            above["earn_percent"] = json!(percent);
            json!({"tiers": [tiers[0], tiers[1], above]})
        };
        for (change, field) in [
            (above(199), "tiers.2.earn_percent"),
            (json!({"ends_on": "2026-12-30"}), "ends_on"),
            (json!({"max_redeem_percent": 0}), "max_redeem_percent"),
            (json!({"min_redeem_points": 1_000_000_000}), "min_redeem_points"),
            (json!({"currency": "USD"}), "currency"),
            (json!({"earn_per_minor": 10_001}), "earn_points"),
            (json!({"point_value_minor": 99}), "point_value_minor"),
            (json!({"expiry_months": 11}), "expiry_months"),
            (json!({"tier_months": 11}), "tier_months"),
            (json!({"tier_keep_months": 11}), "tier_keep_months"),
            (json!({"tier_basis": "points"}), "tier_basis"),
            (json!({"tiers": []}), "tiers"),
            (json!({"tiers": [tiers[0]]}), "tiers"),
            (changed(0, "threshold", json!(1_000_001)), "tiers.0.threshold"),
            (changed(1, "earn_percent", json!(199)), "tiers.1.earn_percent"),
            (changed(1, "price_list_id", Value::Null), "tiers.1.price_list_id"),
        ] {
            let mut problems = post(next(&tiers, change.clone())).await.2;
            problems.dedup();
            assert_eq!(problems, [format!("{field}:worse")], "{change}");
        }
        let better = json!({"earn_points": 2, "earn_per_minor": 15_000, "expiry_months": null, "worse_reason": "không cần"});
        let mut made = next(&tiers, better);
        made["tiers"] = above(200)["tiers"].clone();
        let made = ok(&club, "POST", "/loyalty/versions", "boss", Some(made)).await;
        assert_eq!(made["worse_reason"], Value::Null);
        // Sau ngày kết thúc đã công bố thì tích thế nào là tuỳ; điểm đã có vẫn phải dùng được như cũ.
        let later = json!({"starts_on": "2027-01-01", "ends_on": "2027-06-30", "earn_points": 0, "tiers": []});
        let mut body = next(&tiers, later);
        ok(&club, "POST", "/loyalty/versions", "boss", Some(body.clone())).await;
        body["starts_on"] = json!("2027-07-01");
        body["ends_on"] = json!("2027-12-31");
        body["max_redeem_percent"] = json!(10);
        assert_eq!(post(body.clone()).await.2, ["max_redeem_percent:worse"]);
        body["worse_reason"] = json!("Sở Công Thương yêu cầu");
        let made = ok(&club, "POST", "/loyalty/versions", "boss", Some(body)).await;
        assert_eq!(made["worse_reason"], "Sở Công Thương yêu cầu");
        // Người mua không thấy lý do nội bộ.
        let public = ok(&club, "GET", "/public/loyalty", "", None).await;
        assert!(public.get("worse_reason").is_none());
    })
    .await
    .unwrap();
}

/// Sửa, xoá, hay chen một bộ vào giữa cũng không làm bộ đứng sau lấy bớt điều đã hứa.
#[tokio::test]
async fn bo_dung_sau_cung_giu_loi() {
    TestDatabase::run(async |test| {
        let (club, tiers) = promised(test).await;
        let write = async |change: Value| {
            ok(&club, "POST", "/loyalty/versions", "boss", Some(next(&tiers, change))).await
        };
        let later = write(json!({"starts_on": "2026-10-01"})).await;
        // Chen một bộ hào phóng hơn vào trước nó.
        let kinder = next(&tiers, json!({"point_value_minor": 200}));
        let no = refused(&club, "POST", "/loyalty/versions", "boss", Some(kinder.clone())).await;
        assert_eq!((no.0, no.1.as_str()), (409, "customers.loyalty_next_rules_worse"));
        let uri = |rules: &Value| format!("/loyalty/versions/{}", text(&rules["id"]));
        let kind = next(&tiers, json!({"starts_on": "2026-10-01", "point_value_minor": 200}));
        let version = text(&later["version"]);
        let (status, answer) =
            call_at(&club, "PUT", &uri(&later), "boss", Some(kind), Some(&version)).await;
        assert_eq!(status.as_u16(), 200, "{answer}");
        let seen = text(&answer["data"]["version"]);
        let middle = ok(&club, "POST", "/loyalty/versions", "boss", Some(kinder)).await;
        // Bộ sau thôi hào phóng: so với bộ ở giữa.
        let body = next(&tiers, json!({"starts_on": "2026-10-01"}));
        let (status, answer) =
            call_at(&club, "PUT", &uri(&later), "boss", Some(body), Some(&seen)).await;
        assert_eq!(
            (status.as_u16(), &answer["errors"][0]["field"]),
            (422, &json!("point_value_minor"))
        );
        // Bộ ở giữa kém bộ đang chạy, có lý do; bộ sau nối theo nó. Xoá bộ ở giữa thì bộ sau lại kém bộ đang chạy mà không nói vì sao.
        let less = json!({"point_value_minor": 50, "worse_reason": "Bất khả kháng"});
        let version = text(&middle["version"]);
        let less = Some(next(&tiers, less));
        let (status, answer) =
            call_at(&club, "PUT", &uri(&middle), "boss", less, Some(&version)).await;
        assert_eq!(status.as_u16(), 200, "{answer}");
        let version = text(&answer["data"]["version"]);
        let same = next(&tiers, json!({"starts_on": "2026-10-01", "point_value_minor": 50}));
        let (status, _) =
            call_at(&club, "PUT", &uri(&later), "boss", Some(same), Some(&seen)).await;
        assert_eq!(status.as_u16(), 200);
        let (status, answer) =
            call_at(&club, "DELETE", &uri(&middle), "boss", None, Some(&version)).await;
        assert_eq!(
            (status.as_u16(), &answer["code"]),
            (409, &json!("customers.loyalty_next_rules_worse"))
        );
        assert_eq!(rows::<Customer>(&club).await.len(), 0);
    })
    .await
    .unwrap();
}

/// File cho người mới tham gia mà có người chưa đủ tuổi theo hồ sơ: nói ở dòng của họ trước khi cộng cho bất cứ ai.
#[tokio::test]
async fn nhap_so_du_co_nguoi_chua_du_tuoi() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let mut ids = Vec::new();
        for name in ["Ada", "Bob", "Cam", "Dan", "Eve"] {
            ids.push(uuid(&customer(&club, "boss", json!({"name": name})).await));
        }
        ids.sort();
        // Không đường API nào ghi ngày sinh này: hồ sơ cũ, hay ngưỡng tuổi của luật vừa nâng.
        let young = Date::new(2015, 1, 1).unwrap();
        let write = club.here.db().begin_write().await.unwrap();
        let update = write.update::<Customer>().set(Customer::BIRTH_DATE, Some(young));
        update.filter(Customer::ID.eq(ids[3])).exec().await.unwrap();
        write.commit().await.unwrap();
        let csv: String = ids.iter().map(|id| format!("\n{id},10")).collect();
        let body = json!({"csv": format!("customer,points{csv}"), "key": "f", "note": "x", "enrol": true, "ages_checked": true});
        let (status, answer) = call(&club, "POST", "/points/import", "boss", Some(body)).await;
        assert_eq!(status.as_u16(), 422, "{answer}");
        assert_eq!(
            (&answer["errors"][0]["field"], &answer["errors"][0]["code"]),
            (&json!("lines.5.customer"), &json!("child"))
        );
        assert_eq!(rows::<Entry>(&club).await.len(), 0);
    })
    .await
    .unwrap();
}

/// Gộp hồ sơ lúc chưa bộ quy tắc nào chạy (bên nhận của một lượt gộp khách thuê mới bắt đầu ngày sau): tới ngày đó thì hạng đặt tay của hồ sơ nguồn vẫn còn.
#[tokio::test]
async fn gop_ho_so_luc_quy_tac_con_cho_ngay() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let (ada, vip) = (club.member("Ada").await, club.member("Ada VIP").await);
        let all = ok(&club, "GET", "/public/loyalty", "", None).await;
        let gold =
            json!({"tier_id": all["tiers"][1]["tier_id"], "until": "2026-10-15", "note": "x"});
        ok(&club, "PUT", &format!("/{vip}/tier"), "boss", Some(gold)).await;
        let write = club.here.db().begin_write().await.unwrap();
        let later = Date::new(2026, 8, 25).unwrap();
        write.update::<Version>().set(Version::STARTS_ON, later).exec().await.unwrap();
        write.commit().await.unwrap();
        merge(&club, ada, vip).await;
        club.morning_of("2026-08-25").await;
        let seen = club.seen(ada).await;
        assert_eq!(
            (&seen["tier"]["name"], &seen["tier"]["until"]),
            (&json!("Vàng"), &json!("2026-10-15"))
        );
        club.audit().await;
    })
    .await
    .unwrap();
}
