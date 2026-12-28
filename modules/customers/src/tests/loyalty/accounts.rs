//! Một người, hai hồ sơ có tài khoản: gộp hai khách thuê, hay lập tài khoản mới sau khi tách. Đường đi đúng giữ đủ điểm, hạn của từng khoản, chi tiêu và hạng; đường mất điểm (xoá hồ sơ) phải nói rõ là chấp nhận mất.

use autoxide_kernel::access::Principal;
use autoxide_kernel::privacy::Subject;

use super::moving::{NGAN, World, world};
use super::*;

async fn merges(club: &Club, to: Uuid, from: Uuid) -> (StatusCode, Value) {
    let body = json!({"source_id": from, "source_version": "*", "account_verified": true});
    let uri = format!("{API}/{to}/merge");
    let sent = club.post(&uri).token(club.who).header("if-match", "*").json(body).send().await;
    let sent = sent.unwrap();
    (sent.status_code(), sent.json())
}

/// Hồ sơ của tài khoản `who`, đã tham gia.
async fn own(club: &Club, who: &str) -> Uuid {
    let made = ok(club, "PATCH", "/me", who, Some(json!({"name": "Ngân"}))).await;
    ok(club, "POST", "/me/membership", who, Some(joins())).await;
    uuid(&text(&made["id"]))
}

async fn detaches(club: &Club, id: Uuid) {
    let (status, body) = call(club, "DELETE", &format!("/{id}/account"), club.who, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

/// (ngày hết hạn, số điểm) của từng ngăn.
async fn buckets(club: &Club, id: Uuid) -> Vec<(String, i64)> {
    let read = club.here.db().read_latest();
    let find = read.find::<Bucket>().filter(Bucket::CUSTOMER_ID.eq(id));
    let rows = find.order_asc(Bucket::EXPIRES_ON).all().await.unwrap();
    rows.iter().map(|row| (row.expires_on.format("%Y-%m-%d").to_string(), row.points)).collect()
}

/// Ngân có hồ sơ ở nhánh Bắc (500 điểm, hạng Bạc nhờ mua 1 triệu); tách; rồi lập hồ sơ thứ hai ở khách cũ hai tháng sau, có 200 điểm.
async fn both_sides(test: &TestDatabase) -> (World, Uuid, Uuid, Uuid) {
    let mut world = world(test).await;
    let north = world.member_at("Ngân", world.north).await;
    let club = &world.club;
    let first = own(club, "ngan").await;
    assert_eq!(merges(club, north, first).await.0, StatusCode::OK);
    club.gives(north, 400).await;
    let order = club.buys(north, 1_000_000).await;
    let moved = world.split().await;
    world.club.orders.send(order, &moved);
    world.club.clock().set(at("2026-10-20T03:00:00Z"));
    let acme = world.acme.clone();
    world.club.go(&acme, "boss");
    let root = own(&world.club, "ngan").await;
    world.club.gives(root, 200).await;
    world.club.go(&moved, "north");
    (world, north, root, order)
}

/// Khách ở khách thuê mới có tài khoản mà bên đó không còn: xoá theo email chỉ gỡ email (chưa chắc của người đang hỏi). Gỡ tài khoản, hay xoá theo ID hồ sơ mà bản xuất nêu, thì hết sạch.
#[tokio::test]
async fn xoa_du_lieu_sau_khi_tach() {
    TestDatabase::run(async |test| {
        let (world, north, ..) = both_sides(test).await;
        let club = &world.club;
        ok(
            club,
            "PATCH",
            &format!("/{north}"),
            "north",
            Some(json!({"email": "ngan@example.com"})),
        )
        .await;
        let people = club.modules().personal_data();
        let email = Subject::Email("ngan@example.com".to_owned());
        let export = async || people.subjects().export(&club.here, &email).await.unwrap();
        let named = export().await["customers"]["named_in_accounts"].clone();
        assert_eq!(named, json!([{"customer_id": north, "matched": "email"}]));
        people.subjects().erase(&club.here, &email).await.unwrap();
        assert_eq!(club.points(north).await, 500);
        assert_eq!(ok(club, "GET", &format!("/{north}"), "north", None).await["name"], "Ngân");
        // Đường thứ nhất: gỡ tài khoản rồi thì hồ sơ LÀ người có email đó.
        ok(
            club,
            "PATCH",
            &format!("/{north}"),
            "north",
            Some(json!({"email": "ngan@example.com"})),
        )
        .await;
        detaches(club, north).await;
        assert_eq!(export().await["customers"]["profiles"][0]["loyalty"]["points"], 500);
        people.subjects().erase(&club.here, &email).await.unwrap();
        assert_eq!(refused(club, "GET", &format!("/{north}"), "north", None).await.0, 404);
        let read = club.here.db().read_latest();
        assert_eq!(read.find::<Entry>().count().await.unwrap(), 0);
        assert_eq!(read.find::<Member>().count().await.unwrap(), 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xoa_theo_id_ho_so_sau_khi_tach() {
    TestDatabase::run(async |test| {
        let (world, north, ..) = both_sides(test).await;
        let club = &world.club;
        let people = club.modules().personal_data();
        people.subjects().erase(&club.here, &Subject::Contact(north)).await.unwrap();
        assert_eq!(refused(club, "GET", &format!("/{north}"), "north", None).await.0, 404);
        let read = club.here.db().read_latest();
        assert_eq!(read.find::<Member>().count().await.unwrap(), 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gop_khach_thue_giu_du_diem_va_hang() {
    TestDatabase::run(async |test| {
        let (mut world, north, root, order) = both_sides(test).await;
        // Một tài khoản có hồ sơ ở cả hai bên: core không gộp được, và không đổi gì.
        assert!(world.club.app.merge_tenant("acme-north", "acme", world.root).await.is_err());
        // Xoá một bên để gộp được là làm mất điểm: phải nói rõ là chấp nhận.
        let uri = format!("/{north}");
        let lost = refused(&world.club, "DELETE", &uri, "north", None).await;
        assert_eq!((lost.0, lost.1.as_str()), (409, "customers.loyalty_would_be_lost"));
        detaches(&world.club, north).await;
        world.merge_back(&[order]).await;
        let club = &world.club;
        assert_eq!((club.points(north).await, club.points(root).await), (500, 200));
        assert_eq!(merges(club, root, north).await.0, StatusCode::OK);
        let expected = [("2027-08-31".to_owned(), 500), ("2027-10-31".to_owned(), 200)];
        assert_eq!(buckets(club, root).await, expected);
        // Chi tiêu vẫn đủ mức Bạc lúc gộp (tháng 10) nên hạn giữ tính lại từ đó, như mọi lần xét.
        let seen = club.seen(root).await;
        assert_eq!(
            (&seen["measured"], &seen["tier"]["name"], &seen["tier"]["until"]),
            (&json!(1_000_000), &json!("Bạc"), &json!("2027-10-31"))
        );
        // Chính người đó thấy đủ.
        assert_eq!(ok(club, "GET", "/me/membership", "ngan", None).await["points"], 700);
        // Đơn cũ trả hàng sau khi gộp: chỉ thu lại điểm của đúng đơn đó.
        club.returns(order, 0).await;
        assert_eq!(club.points(root).await, 600);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Sau khi tách, tài khoản cũ ở lại khách kia. Người đó lập tài khoản mới ở đây: gỡ tài khoản cũ khỏi hồ sơ cũ rồi gộp.
#[tokio::test]
async fn tai_khoan_moi_sau_khi_tach() {
    TestDatabase::run(async |test| {
        let mut world = world(test).await;
        let old = world.member_at("Ngân", world.north).await;
        let club = &world.club;
        assert_eq!(merges(club, old, own(club, "ngan").await).await.0, StatusCode::OK);
        club.gives(old, 500).await;
        let open = club.places(old, &[goods(100_000)], 50).await.unwrap();
        let moved = world.split().await;
        let club = &world.club;
        club.orders.send(open, &moved);
        let again = Principal::new(Uuid::from_u128(NGAN + 1), []);
        club.app.users().set("ngan-moi", again.in_tenant(moved.id()));
        let new = own(club, "ngan-moi").await;
        club.gives(new, 7).await;
        let (status, body) = merges(club, new, old).await;
        assert_eq!((status.as_u16(), &body["code"]), (409, &json!("customers.both_have_accounts")));
        detaches(club, old).await;
        assert_eq!(merges(club, new, old).await.0, StatusCode::OK);
        // Đơn đang dở của hồ sơ cũ huỷ sau khi gộp: điểm về đúng người.
        club.cancels(open).await;
        assert_eq!(ok(club, "GET", "/me/membership", "ngan-moi", None).await["points"], 507);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Gỡ tài khoản: quyền riêng, một lần, không mất gì của hồ sơ; người đó mất đường xem hồ sơ này.
#[tokio::test]
async fn go_tai_khoan() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let lan = own(&club, "lan").await;
        club.gives(lan, 9).await;
        let uri = format!("/{lan}/account");
        assert_eq!(refused(&club, "DELETE", &uri, "minh", None).await.0, 403);
        detaches(&club, lan).await;
        let again = refused(&club, "DELETE", &uri, "boss", None).await;
        assert_eq!((again.0, again.1.as_str()), (409, "customers.no_account"));
        assert_eq!(club.points(lan).await, 9);
        assert_eq!(refused(&club, "GET", "/me", "lan", None).await.0, 404);
        let shown = ok(&club, "GET", &format!("/{lan}"), "boss", None).await;
        assert_eq!((&shown["user_id"], &shown["name"]), (&Value::Null, &json!("Ngân")));
        // Email, số người đó từng tự gõ vẫn là lời tự khai.
        let events = crate::tests::customers::kit::events(&club, "customers_events").await;
        let last = events.iter().rfind(|(name, _)| name == "customers.customer_updated");
        assert!(last.unwrap().1.contains("account"), "{last:?}");
    })
    .await
    .unwrap();
}

/// Xoá hồ sơ còn điểm, hạng, chi tiêu hay đơn đang trả bằng điểm: từ chối, trừ khi nói rõ. Hồ sơ không còn gì để mất thì xoá như thường.
#[tokio::test]
async fn xoa_ho_so_con_diem() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let code = "customers.loyalty_would_be_lost";
        let empty = club.member("Không có gì").await;
        let (points, spent, open) =
            (club.member("Điểm").await, club.member("Mua").await, club.member("Đơn dở").await);
        let given = club.member("Hạng đặt tay").await;
        club.gives(points, 5).await;
        club.buys(spent, 9_000).await;
        club.gives(open, 10).await;
        club.places(open, &[goods(100_000)], 10).await.unwrap();
        let all = ok(&club, "GET", "/public/loyalty", "", None).await;
        let tier =
            json!({"tier_id": all["tiers"][0]["tier_id"], "until": "2026-09-30", "note": "x"});
        ok(&club, "PUT", &format!("/{given}/tier"), "boss", Some(tier)).await;
        for id in [points, spent, open, given] {
            let no = refused(&club, "DELETE", &format!("/{id}"), "boss", None).await;
            assert_eq!((no.0, no.1.as_str()), (409, code), "{no:?}");
            assert_eq!(club.seen(id).await["customer_id"], json!(id));
        }
        for (id, query) in
            [(empty, ""), (points, "?lose_loyalty=true"), (open, "?lose_loyalty=true")]
        {
            let uri = format!("/{id}{query}");
            assert_eq!(call(&club, "DELETE", &uri, "boss", None).await.0, StatusCode::NO_CONTENT);
        }
        // Đã rời chương trình thì không còn gì.
        for (method, uri) in
            [("DELETE", format!("/{given}/membership")), ("DELETE", format!("/{given}"))]
        {
            assert_eq!(call(&club, method, &uri, "boss", None).await.0, StatusCode::NO_CONTENT);
        }
        // Xoá theo yêu cầu của chính người đó thì không hỏi gì.
        let subject = autoxide_kernel::privacy::Subject::Contact(spent);
        club.modules().personal_data().subjects().erase(&club.here, &subject).await.unwrap();
        assert_eq!(call(&club, "GET", &format!("/{spent}"), "boss", None).await.0.as_u16(), 404);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Cộng điểm và xoá cùng lúc: hoặc xoá trước (cộng báo không có khách), hoặc cộng trước và lệnh xoá dừng lại. Không bao giờ vừa cộng vừa xoá.
#[tokio::test]
async fn xoa_luc_dang_cong_diem() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        for _ in 0..8 {
            let id = club.member("Ada").await;
            let give = json!({"key": "k", "points": 5, "reason": "goodwill", "note": "x"});
            let (uri, points) = (format!("/{id}"), format!("/{id}/points"));
            let (gone, given) = tokio::join!(
                call(&club, "DELETE", &uri, "boss", None),
                call(&club, "POST", &points, "boss", Some(give)),
            );
            let found = (gone.0.as_u16(), given.0.as_u16());
            assert!(matches!(found, (204, 404) | (409, 200)), "{found:?} {} {}", gone.1, given.1);
        }
        club.audit().await;
    })
    .await
    .unwrap();
}
