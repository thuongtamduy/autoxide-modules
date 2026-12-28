//! Những chỗ lần kiểm độc lập thứ sáu đã phá: gộp hồ sơ biến email tự gõ thành đã kiểm, ngày sinh sai còn ở hồ sơ, ngày sinh nhỏ hơn mất khi gộp, AI agent khai tuổi thay người.

use autoxide_kernel::access::{ActorKind, Principal};

use super::merging::merge;
use super::moving::world;
use super::review5::{MAIL, detaches, erases, exported, next, promised};
use super::*;
use crate::contacts::release;
use crate::loyalty::balances::received;

/// Lời tham gia, với ngày sinh này (`None`: không gửi).
fn born(day: Option<&str>) -> Option<Value> {
    let mut body = joins();
    match day {
        Some(day) => body["birth_date"] = json!(day),
        None => drop(body.as_object_mut().unwrap().remove("birth_date")),
    }
    Some(body)
}

/// Ngân gõ email của Ada, nhân viên gộp hồ sơ đó vào hồ sơ quầy của chính Ngân, rồi tài khoản bị gỡ: gộp là nói "một người", không phải "email này của họ".
#[tokio::test]
async fn gop_khong_kiem_ho_email() {
    for (split, into_account) in [(false, false), (true, false), (false, true)] {
        TestDatabase::run(async |test| {
            let mut world = world(test).await;
            let north = world.member_at("Ngân", world.north).await;
            let club = &world.club;
            let me = json!({"name": "Ngân", "email": MAIL});
            let own = uuid(&text(&ok(club, "PATCH", "/me", "ngan", Some(me)).await["id"]));
            let kept = if into_account {
                merge(club, own, north).await;
                own
            } else {
                merge(club, north, own).await;
                north
            };
            let shown = ok(club, "GET", &format!("/{kept}"), club.who, None).await;
            assert_eq!(shown["unchecked"], json!(["email"]));
            // Còn tài khoản: Ada thật vẫn được thêm, và file điểm theo email không cộng cho Ngân.
            let csv =
                json!({"csv": format!("customer,points\n{MAIL},100"), "key": "k", "note": "x"});
            let found = refused(club, "POST", "/points/import", club.who, Some(csv)).await;
            assert_eq!((found.0, found.2), (422, vec!["lines.2.customer:not_checked".to_owned()]));
            if split {
                world.split().await;
            }
            let club = &world.club;
            detaches(club, kept).await;
            // Gộp thêm một hồ sơ quầy không có email sau khi gỡ: vẫn chưa ai kiểm.
            let other = uuid(
                &customer(club, club.who, json!({"name": "Ngân", "org_id": world.north})).await,
            );
            merge(club, other, kept).await;
            let named = json!([{"customer_id": other, "matched": "email"}]);
            assert_eq!(exported(club).await, (0, named), "{split} {into_account}");
            erases(club).await;
            let left = ok(club, "GET", &format!("/{other}"), club.who, None).await;
            assert_eq!((&left["name"], &left["email"]), (&json!("Ngân"), &Value::Null));
        })
        .await
        .unwrap();
    }
}

/// Một trong hai bên có đúng email đó do nhân viên ghi thì sau khi gộp nó vẫn là đã kiểm.
#[tokio::test]
async fn gop_giu_email_nhan_vien_ghi() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let me = json!({"name": "Ada", "email": MAIL, "phone": "0912 000 111"});
        let own = uuid(&text(&ok(&club, "PATCH", "/me", "lan", Some(me)).await["id"]));
        let counter = uuid(&customer(&club, "boss", json!({"name": "Ada", "email": MAIL})).await);
        merge(&club, own, counter).await;
        detaches(&club, own).await;
        let shown = ok(&club, "GET", &format!("/{own}"), "boss", None).await;
        assert_eq!(shown["unchecked"], json!(["phone"]));
        assert_eq!(exported(&club).await.0, 1);
    })
    .await
    .unwrap();
}

/// Xác nhận email, số của khách `id`, theo đúng phiên bản vừa đọc.
async fn checks(club: &Club, id: &str, who: &str, kinds: Value) -> (u16, Value) {
    let uri = format!("/{id}");
    let version = text(&ok(club, "GET", &uri, "boss", None).await["version"]);
    let body = Some(json!({"checked": kinds}));
    let (status, answer) = call_at(club, "PATCH", &uri, who, body, Some(&version)).await;
    (status.as_u16(), answer)
}

fn problems(answer: &Value) -> Vec<String> {
    let all = answer["errors"].as_array().unwrap().iter();
    all.map(|one| format!("{}:{}", text(&one["field"]), text(&one["code"]))).collect()
}

/// Nhân viên kiểm được email là của người đó thì nói ra; hồ sơ khác đang giữ nó thì báo trùng. Từ đó xuất, xoá theo email là trọn hồ sơ, dù còn tài khoản hay không.
#[tokio::test]
async fn nhan_vien_xac_nhan() {
    for detached in [false, true] {
        TestDatabase::run(async |test| {
            let club = club(test).await;
            let me = json!({"name": "Ada", "email": MAIL});
            let own = text(&ok(&club, "PATCH", "/me", "lan", Some(me)).await["id"]);
            let uri = format!("/{own}");
            for (kind, problem) in [("phone", "missing"), ("name", "choice")] {
                let (_, answer) = checks(&club, &own, "boss", json!([kind])).await;
                assert_eq!(problems(&answer), [format!("checked.0:{problem}")]);
            }
            let blind = Some(json!({"checked": ["email"]}));
            let found = refused(&club, "PATCH", &uri, "boss", blind).await;
            assert_eq!(found.2, ["checked:version"]);
            if detached {
                detaches(&club, uuid(&own)).await;
            }
            assert_eq!(exported(&club).await.0, 0);
            // Gửi lại đúng email như mọi form vẫn làm thì chưa phải là đã kiểm.
            let same = json!({"name": "Ada B", "email": MAIL});
            let shown = ok(&club, "PATCH", &uri, "boss", Some(same)).await;
            assert_eq!(shown["unchecked"], json!(["email"]));
            let (status, answer) = checks(&club, &own, "boss", json!(["email"])).await;
            assert_eq!((status, &answer["data"]["unchecked"]), (200, &json!([])));
            assert_eq!(exported(&club).await.0, 1);
            // Người khác tự gõ cùng email; nhân viên không xác nhận được cho họ nữa.
            let me = json!({"name": "Hoa", "email": MAIL});
            let other = text(&ok(&club, "PATCH", "/me", "minh", Some(me)).await["id"]);
            let (status, answer) = checks(&club, &other, "boss", json!(["email"])).await;
            assert_eq!((status, &answer["code"]), (409, &json!("customers.email_taken")));
            erases(&club).await;
            assert_eq!(call(&club, "GET", &uri, "boss", None).await.0.as_u16(), 404);
            let left = ok(&club, "GET", &format!("/{other}"), "boss", None).await;
            assert_eq!((&left["name"], &left["email"]), (&json!("Hoa"), &Value::Null));
        })
        .await
        .unwrap();
    }
}

/// AI agent không gọi lại, không gửi thư cho ai: nó không xác nhận được, và email nó sửa thì chờ người kiểm, kể cả khi nó xoá đi rồi ghi lại.
#[tokio::test]
async fn ai_agent_khong_xac_nhan_duoc() {
    for detached in [false, true] {
        TestDatabase::run(async |test| {
            let club = with_agent(test).await;
            let me = json!({"name": "Lan", "email": MAIL});
            let own = text(&ok(&club, "PATCH", "/me", "lan", Some(me)).await["id"]);
            if detached {
                detaches(&club, uuid(&own)).await;
            }
            let (_, answer) = checks(&club, &own, "agent", json!(["email"])).await;
            assert_eq!(problems(&answer), ["checked:person"]);
            for email in ["", MAIL] {
                let body = Some(json!({"email": email}));
                ok(&club, "PATCH", &format!("/{own}"), "agent", body).await;
            }
            let shown = ok(&club, "GET", &format!("/{own}"), "boss", None).await;
            assert_eq!(shown["unchecked"], json!(["email"]), "{detached}");
            assert_eq!(exported(&club).await.0, 0);
            // Ada thật vẫn được thêm.
            customer(&club, "boss", json!({"name": "Ada", "email": MAIL})).await;
        })
        .await
        .unwrap();
    }
}

/// Xoá theo email không làm số điện thoại đã kiểm của hồ sơ đó thành chưa kiểm, dù số ấy vừa được hồ sơ khác nhả ra.
#[tokio::test]
async fn xoa_email_giu_so_da_kiem() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let me = json!({"name": "Ada", "email": MAIL, "phone": "0912 000 111"});
        let own = text(&ok(&club, "PATCH", "/me", "lan", Some(me)).await["id"]);
        assert_eq!(checks(&club, &own, "boss", json!(["phone"])).await.0, 200);
        detaches(&club, uuid(&own)).await;
        // Như sau khi gộp khách thuê: bên kia giữ số, rồi bỏ.
        let write = club.here.db().begin_write().await.unwrap();
        release(&write, uuid(&own)).await.unwrap();
        write.commit().await.unwrap();
        erases(&club).await;
        let shown = ok(&club, "GET", &format!("/{own}"), "boss", None).await;
        assert_eq!((&shown["email"], &shown["unchecked"]), (&Value::Null, &json!([])));
        let other = json!({"name": "Bob", "phone": "0912 000 111"});
        let found = refused(&club, "POST", "", "boss", Some(other)).await;
        assert_eq!((found.0, found.1.as_str()), (409, "customers.phone_taken"));
    })
    .await
    .unwrap();
}

/// Hồ sơ ghi nhầm 17 tuổi, nhân viên sửa ở lệnh tham gia: các lệnh sau đó không khoá lại người lớn.
#[tokio::test]
async fn nhan_vien_sua_tuoi_thi_giu() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let me = json!({"name": "Lan", "birth_date": "2009-03-04"});
        let lan = uuid(&text(&ok(&club, "PATCH", "/me", "lan", Some(me)).await["id"]));
        let joined = ok(&club, "POST", "/me/membership", "lan", born(None)).await;
        assert_eq!(joined["adult"], false);
        let uri = format!("/{lan}/membership");
        ok(&club, "POST", &uri, "boss", born(Some("1990-01-01"))).await;
        let own = ok(&club, "GET", &format!("/{lan}"), "boss", None).await;
        assert_eq!(own["birth_date"], "1990-01-01");
        ok(&club, "POST", &uri, "boss", born(None)).await;
        ok(&club, "POST", "/me/membership", "lan", born(None)).await;
        let other = uuid(&customer(&club, "boss", json!({"name": "Lan"})).await);
        merge(&club, lan, other).await;
        assert_eq!(club.seen(lan).await["adult"], true);
        // Hồ sơ chưa có ngày sinh thì ngày gửi lúc tham gia vẫn không được giữ.
        let ada = club.member("Ada").await;
        let ada = ok(&club, "GET", &format!("/{ada}"), "boss", None).await;
        assert_eq!(ada["birth_date"], Value::Null);
    })
    .await
    .unwrap();
}

/// Hai hồ sơ hai ngày sinh: tin ngày nhỏ tuổi hơn, trừ khi người gộp chọn ngày kia.
#[tokio::test]
async fn gop_hai_ngay_sinh() {
    for (kept, gone, take, adult) in [
        ("1990-01-01", "2009-03-04", json!([]), false),
        ("2009-03-04", "1990-01-01", json!([]), false),
        ("2009-03-04", "1990-01-01", json!(["birth_date"]), true),
    ] {
        TestDatabase::run(async |test| {
            let club = club(test).await;
            let with = |day: &str| json!({"name": "Ada", "birth_date": day});
            let ada = uuid(&customer(&club, "boss", with(kept)).await);
            club.enrol(ada).await;
            ok(&club, "POST", &format!("/{ada}/membership"), "boss", born(Some(kept))).await;
            let other = customer(&club, "boss", with(gone)).await;
            let body = json!({"source_id": other, "source_version": "*", "take": take});
            let sent = club.post(&format!("{API}/{ada}/merge")).token("boss");
            let sent = sent.header("if-match", "*").json(body).send().await.unwrap();
            assert!(sent.status_code().is_success(), "{}", sent.text());
            let seen = club.seen(ada).await["adult"].clone();
            assert_eq!(seen, adult, "{kept} {gone} {take}");
            // `promotions` hỏi: hàng nào không được khuyến mại cho người này.
            let known = club.app.api::<dyn crate::api::Customers>().unwrap();
            let known = known.customers(&club.here, &[ada]).await.unwrap();
            let beer: &[&str] = if adult { &[] } else { &["beer"] };
            assert_eq!(known[&ada].no_promotion_groups, beer);
        })
        .await
        .unwrap();
    }
}

/// Cửa hàng có thêm một AI agent (`agent`) có đủ quyền.
async fn with_agent(test: &TestDatabase) -> Club {
    with_other(test, ActorKind::Agent).await
}

/// Như trên, bên gọi `agent` thuộc loại `kind`.
async fn with_other(test: &TestDatabase, kind: ActorKind) -> Club {
    test.clock().set(at(OPENING));
    let agent = Principal::new(Uuid::from_u128(0xa1), ALL.map(str::to_owned));
    let agent = agent.with_actor_kind(kind);
    let club = Club::over(shop_of(builder(test).principal("agent", agent)).await);
    ok(&club, "POST", "/loyalty/versions", "boss", Some(rules(json!({})))).await;
    club
}

/// AI agent nói người 17 tuổi là người lớn thì không được tin hơn lời người đó tự khai. Hội viên hoá ra là trẻ em thì câu trả lời nói việc phải làm.
#[tokio::test]
async fn ai_agent_khai_tuoi() {
    TestDatabase::run(async |test| {
        let club = with_agent(test).await;
        ok(&club, "PATCH", "/me", "lan", Some(json!({"name": "Lan"}))).await;
        let me = ok(&club, "POST", "/me/membership", "lan", born(Some("2009-03-04"))).await;
        let lan = uuid(&text(&me["customer_id"]));
        let uri = format!("/{lan}/membership");
        ok(&club, "POST", &uri, "agent", born(Some("1990-01-01"))).await;
        ok(&club, "PATCH", &format!("/{lan}"), "agent", Some(json!({"birth_date": "1990-01-01"})))
            .await;
        assert_eq!(club.seen(lan).await["adult"], false);
        ok(&club, "POST", &uri, "boss", born(Some("1990-01-01"))).await;
        assert_eq!(club.seen(lan).await["adult"], true);
        let (_, answer) = call(&club, "POST", &uri, "boss", born(Some("2012-01-01"))).await;
        assert_eq!(answer["errors"][0]["code"], "child");
        let told = text(&answer["errors"][0]["detail"]);
        assert!(told.contains("takes part already"), "{answer}");
    })
    .await
    .unwrap();
}

/// Đảo hai hạng cũng là lấy bớt: người đã tới Vàng rơi xuống Bạc.
#[tokio::test]
async fn dao_thu_tu_hang() {
    TestDatabase::run(async |test| {
        let (club, tiers) = promised(test).await;
        let mut gold = tiers[1].clone();
        gold["threshold"] = json!(500_000);
        let body = next(&[gold, tiers[0].clone()], json!({}));
        let found = refused(&club, "POST", "/loyalty/versions", "boss", Some(body)).await;
        assert!(found.2.contains(&"tiers.1.earn_percent:worse".to_owned()), "{:?}", found.2);
    })
    .await
    .unwrap();
}

/// Lý do đã ghi ở bộ đứng sau chỉ nói về điều nó đang lấy bớt: chen, sửa hay xoá bộ trước nó mà làm nó lấy thêm thì vẫn bị từ chối.
#[tokio::test]
async fn ly_do_cu_khong_che_dieu_moi() {
    TestDatabase::run(async |test| {
        let (club, tiers) = promised(test).await;
        let write = async |change: Value| {
            call(&club, "POST", "/loyalty/versions", "boss", Some(next(&tiers, change))).await
        };
        let why = "Cơ quan quản lý yêu cầu";
        let october = json!({"starts_on": "2026-10-01", "point_value_minor": 50, "max_redeem_percent": 40, "worse_reason": why});
        assert!(write(october).await.0.is_success());
        let worse = "customers.loyalty_next_rules_worse";
        // Điều khác (hạn điểm), rồi đúng điều đã nói nhưng nhiều hơn (điểm từ 200 xuống 50 chứ không phải từ 100).
        for change in [json!({"expiry_months": null}), json!({"point_value_minor": 200})] {
            let (status, answer) = write(change.clone()).await;
            assert_eq!((status.as_u16(), &answer["code"]), (409, &json!(worse)), "{change}");
        }
        // Không lấy thêm gì của ai thì chen được; bộ ở giữa có lý do của nó.
        let (status, middle) = write(json!({"point_value_minor": 50, "worse_reason": why})).await;
        assert!(status.is_success(), "{middle}");
        // Xoá nó thì bộ tháng 10 tự lấy bớt điểm, mà lý do ghi lúc đầu đã nói.
        let own = &middle["data"];
        let uri = format!("/loyalty/versions/{}", text(&own["id"]));
        let version = text(&own["version"]);
        let (status, answer) = call_at(&club, "DELETE", &uri, "boss", None, Some(&version)).await;
        // Lúc này lý do chỉ còn nói về mức tối đa, vì so với bộ giữa thì điểm không kém đi.
        assert_eq!((status.as_u16(), &answer["code"]), (409, &json!(worse)));
    })
    .await
    .unwrap();
}

/// Một file có hai dòng của hai hồ sơ, và hai hồ sơ đó gộp làm một trong lúc đang cộng: thiếu điểm của dòng nào thì phải nói ra.
#[tokio::test]
async fn nhap_so_du_luc_gop() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        // Từng lượt lệch nhau một chút; điều kiểm là đúng ở mọi thứ tự.
        for round in 0..12_u64 {
            let mut people = Vec::new();
            for name in ["Ada", "Ada2"] {
                people.push(club.member(name).await);
            }
            let (first, second) = (people[0], people[1]);
            let csv = format!("customer,points\n{first},100\n{second},{}", 100 + round % 2 * 100);
            let body = json!({"csv": csv, "key": format!("f{round}"), "note": "x"});
            let joined = async {
                tokio::time::sleep(std::time::Duration::from_millis(round)).await;
                let body = json!({"source_id": first, "source_version": "*"});
                let sent = club.post(&format!("{API}/{second}/merge")).token("boss");
                sent.header("if-match", "*").json(body).send().await.unwrap()
            };
            let sent = call(&club, "POST", "/points/import", "boss", Some(body));
            let ((status, answer), _) = tokio::join!(sent, joined);
            let told = answer["data"]["missed"].as_array().is_some_and(|all| !all.is_empty());
            let have = club.points(second).await;
            let all = 200 + i64::try_from(round % 2).unwrap() * 100;
            assert!(!status.is_success() || told || have == all, "{have} {answer}");
            club.audit().await;
        }
        // Đúng lúc giữa hai lô: dòng của Ada đã cộng, hồ sơ đã gộp, giờ tới dòng của Ada2, dù số điểm khác hay trùng.
        let (ada, other) = (club.member("Ada").await, club.member("Ada2").await);
        let body = json!({"csv": format!("customer,points\n{ada},100"), "key": "k", "note": "x"});
        ok(&club, "POST", "/points/import", "boss", Some(body)).await;
        merge(&club, other, ada).await;
        let transaction = club.here.db().begin_write().await.unwrap();
        for points in [100, 200] {
            let found = received(&transaction, other, points, "import:k").await;
            assert_eq!(found.unwrap_err().code(), "customers.balance_unclear");
        }
        let fresh = received(&transaction, other, 100, "import:other").await;
        assert!(!fresh.unwrap());
        transaction.rollback().await.unwrap();
    })
    .await
    .unwrap();
}

/// Máy chủ dừng giữa file, hai hồ sơ trong file gộp làm một, rồi file được gửi lại: dòng còn lại không được coi là đã cộng, và người đã có điểm không được cộng thêm.
#[tokio::test]
async fn gui_lai_file_sau_khi_gop() {
    for bee_points in [100, 70] {
        TestDatabase::run(async |test| {
            let club = club(test).await;
            let mut people = Vec::new();
            for name in ["Ada", "Bee", "Cam"] {
                people.push(club.member(name).await);
            }
            let (ada, bee, cam) = (people[0], people[1], people[2]);
            let sends = async |lines: String| {
                let csv = format!("customer,points\n{lines}");
                let body = json!({"csv": csv, "key": "k", "note": "x"});
                ok(&club, "POST", "/points/import", "boss", Some(body)).await
            };
            sends(format!("{bee},{bee_points}\n{cam},50")).await;
            merge(&club, ada, bee).await;
            for _ in 0..2 {
                let told = sends(format!("{ada},100\n{cam},50")).await;
                assert_eq!((&told["added"], &told["known"]), (&json!(0), &json!(1)));
                assert_eq!(told["missed"][0]["code"], "customers.balance_unclear");
            }
            assert_eq!((club.points(ada).await, club.points(cam).await), (bee_points, 50));
            // Người đã có đúng dòng của mình thì hồ sơ nào gộp vào sau đó cũng không làm dòng ấy thành không rõ: hồ sơ ngoài file, hay một dòng khác của file cũng đã cộng.
            let (dan, eve) = (club.member("Dan").await, club.member("Eve").await);
            let send = async |lines: String| {
                let body = json!({"csv": format!("customer,points\n{lines}"), "key": "later", "note": "x"});
                ok(&club, "POST", "/points/import", "boss", Some(body)).await
            };
            send(format!("{dan},7\n{eve},9")).await;
            let old = uuid(&customer(&club, "boss", json!({"name": "Dan cũ"})).await);
            merge(&club, dan, old).await;
            assert_eq!(send(format!("{dan},7\n{eve},9")).await["known"], 2);
            merge(&club, dan, eve).await;
            let told = send(format!("{dan},7")).await;
            assert_eq!((&told["known"], &told["missed"]), (&json!(1), &json!([])));
            assert_eq!(club.points(dan).await, 16);
            // Gộp tiếp thì dòng của Bee vẫn là của Bee.
            let last = club.member("Ada mới").await;
            merge(&club, last, ada).await;
            let told = sends(format!("{last},100")).await;
            assert_eq!(told["missed"][0]["code"], "customers.balance_unclear");
            club.audit().await;
        })
        .await
        .unwrap();
    }
}

/// Kéo dài bộ trước làm điều bộ sau lấy bớt mất lâu hơn: lý do cũ không đủ. Chữ quyền lợi của một hạng bị bỏ trống cũng là lấy bớt.
#[tokio::test]
async fn keo_dai_bo_truoc_va_bo_quyen_loi() {
    TestDatabase::run(async |test| {
        let (club, tiers) = promised(test).await;
        let mut silent = tiers.clone();
        silent[1]["benefits"] = Value::Null;
        // Chen một hạng không có quyền lợi nào lên trên Vàng thì người ở mức đó cũng mất.
        let mut above = tiers[1].clone();
        above["tier_id"] = Value::Null;
        above["name"] = json!("Bạch kim");
        above["threshold"] = json!(5_000_001);
        above["benefits"] = Value::Null;
        let three = next(&[tiers[0].clone(), tiers[1].clone(), above], json!({}));
        let found = refused(&club, "POST", "/loyalty/versions", "boss", Some(three)).await;
        assert_eq!(found.2, ["tiers.2.benefits:worse"]);
        let found = refused(&club, "POST", "/loyalty/versions", "boss", Some(next(&silent, json!({})))).await;
        assert_eq!(found.2, ["tiers.1.benefits:worse"]);
        let write = async |change: Value| {
            ok(&club, "POST", "/loyalty/versions", "boss", Some(next(&tiers, change))).await
        };
        let middle = write(json!({})).await;
        write(json!({"starts_on": "2026-12-30", "ends_on": "2030-12-31", "earn_per_minor": 20_000, "worse_reason": "Hai ngày cuối"})).await;
        let uri = format!("/loyalty/versions/{}", text(&middle["id"]));
        let longer = Some(next(&tiers, json!({"ends_on": "2030-12-31"})));
        let version = text(&middle["version"]);
        let (status, answer) = call_at(&club, "PUT", &uri, "boss", longer, Some(&version)).await;
        let worse = json!("customers.loyalty_next_rules_worse");
        assert_eq!((status.as_u16(), &answer["code"]), (409, &worse));
    })
    .await
    .unwrap();
}

/// Email do máy ghi vào hồ sơ khác thì gộp vào hồ sơ của một tài khoản cũng chưa phải là đã kiểm, gộp chiều nào, máy tạo hay máy sửa. Người đã ghi hay xác nhận thì mới là đã kiểm.
#[tokio::test]
async fn email_may_ghi_khong_la_da_kiem() {
    for (edits, into_account, confirmed) in
        [(false, true, false), (true, true, false), (false, false, false), (false, true, true)]
    {
        TestDatabase::run(async |test| {
            let club = with_agent(test).await;
            let me = json!({"name": "Ngân", "email": MAIL});
            let own = uuid(&text(&ok(&club, "PATCH", "/me", "lan", Some(me)).await["id"]));
            let copy = json!({"name": "Ngân", "email": MAIL});
            let other = if edits {
                let made = customer(&club, "boss", json!({"name": "Ngân"})).await;
                ok(&club, "PATCH", &format!("/{made}"), "agent", Some(copy)).await;
                made
            } else {
                customer(&club, "agent", copy).await
            };
            if confirmed {
                assert_eq!(checks(&club, &other, "boss", json!(["email"])).await.0, 200);
            }
            let other = uuid(&other);
            let (kept, gone) = if into_account { (own, other) } else { (other, own) };
            merge(&club, kept, gone).await;
            let shown = ok(&club, "GET", &format!("/{kept}"), "boss", None).await;
            let unchecked = if confirmed { json!([]) } else { json!(["email"]) };
            assert_eq!(shown["unchecked"], unchecked, "{edits} {into_account}");
            assert_eq!(exported(&club).await.0, usize::from(confirmed));
        })
        .await
        .unwrap();
    }
}

/// Bỏ email lúc còn dấu, gỡ tài khoản hay gộp lúc nó trống, rồi máy ghi lại: vẫn chưa kiểm. Dấu trên ô trống không làm khó người gộp.
#[tokio::test]
async fn dau_o_lai_khi_email_trong() {
    for merges in [false, true] {
        TestDatabase::run(async |test| {
            let club = with_agent(test).await;
            let me = json!({"name": "Ngân", "email": MAIL});
            let own = uuid(&text(&ok(&club, "PATCH", "/me", "lan", Some(me)).await["id"]));
            let counter = uuid(&customer(&club, "boss", json!({"name": "Ngân"})).await);
            merge(&club, counter, own).await;
            let uri = format!("/{counter}");
            let empty = Some(json!({"email": ""}));
            let mut kept = counter;
            if merges {
                detaches(&club, counter).await;
                ok(&club, "PATCH", &uri, "agent", empty).await;
                kept = uuid(&customer(&club, "boss", json!({"name": "Ngân"})).await);
                let body = json!({"source_id": counter, "source_version": "*"});
                let sent = club.post(&format!("{API}/{kept}/merge")).token("boss");
                let sent = sent.header("if-match", "*").json(body).send().await.unwrap();
                assert!(sent.status_code().is_success(), "{}", sent.text());
            } else {
                ok(&club, "PATCH", &uri, "agent", empty).await;
                detaches(&club, counter).await;
            }
            let uri = format!("/{kept}");
            let again = Some(json!({"email": MAIL}));
            let shown = ok(&club, "PATCH", &uri, "agent", again.clone()).await;
            assert_eq!(shown["unchecked"], json!(["email"]), "{merges}");
            assert_eq!(exported(&club).await.0, 0);
            // Người ghi thì hết dấu.
            ok(&club, "PATCH", &uri, "boss", Some(json!({"email": ""}))).await;
            let shown = ok(&club, "PATCH", &uri, "boss", again).await;
            assert_eq!(shown["unchecked"], json!([]));
        })
        .await
        .unwrap();
    }
}

/// Hệ thống khác gọi bằng API key cũng không xác nhận được.
#[tokio::test]
async fn he_thong_khac_khong_xac_nhan_duoc() {
    for kind in [ActorKind::Service, ActorKind::App] {
        TestDatabase::run(async |test| {
            let club = with_other(test, kind).await;
            let me = json!({"name": "Lan", "email": MAIL});
            let own = text(&ok(&club, "PATCH", "/me", "lan", Some(me)).await["id"]);
            let (_, answer) = checks(&club, &own, "agent", json!(["email"])).await;
            assert_eq!(problems(&answer), ["checked:person"]);
        })
        .await
        .unwrap();
    }
}

/// Hồ sơ quầy nhận tài khoản lúc gộp, rồi gỡ khi email và số đều đã kiểm: email máy ghi sau đó vẫn chờ người kiểm, kể cả khi hồ sơ gộp tiếp vào hồ sơ khác.
#[tokio::test]
async fn nho_tung_co_tai_khoan_sau_khi_gop() {
    for further in [false, true] {
        TestDatabase::run(async |test| {
            let club = with_other(test, ActorKind::Service).await;
            let own = ok(&club, "PATCH", "/me", "lan", Some(json!({"name": "Lan"}))).await;
            let known = json!({"name": "Lan", "email": "lan@example.com", "phone": "0912000111"});
            let mut kept = uuid(&customer(&club, "boss", known).await);
            merge(&club, kept, uuid(&text(&own["id"]))).await;
            detaches(&club, kept).await;
            if further {
                let last = uuid(&customer(&club, "boss", json!({"name": "Lan"})).await);
                merge(&club, last, kept).await;
                kept = last;
            }
            let shown = ok(&club, "GET", &format!("/{kept}"), "boss", None).await;
            assert_eq!(shown["unchecked"], json!([]));
            let (uri, new) = (format!("/{kept}"), json!({"email": MAIL}));
            let shown = ok(&club, "PATCH", &uri, "agent", Some(new)).await;
            assert_eq!(shown["unchecked"], json!(["email"]), "{further}");
            assert_eq!(exported(&club).await.0, 0);
        })
        .await
        .unwrap();
    }
}
