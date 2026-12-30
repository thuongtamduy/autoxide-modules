//! Một người, hai hồ sơ có tài khoản vì họ lập tài khoản mới. Đường đi đúng giữ đủ điểm, hạn của từng khoản, chi tiêu và hạng; đường mất điểm (xoá hồ sơ) phải nói rõ là chấp nhận mất.

use autoxide_kernel::privacy::Subject;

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

/// Hồ sơ quầy của Ngân đã gộp với hồ sơ của tài khoản `lan`: 500 điểm, hạng Bạc nhờ đơn 1 triệu (trả về cùng).
async fn ngan(test: &TestDatabase) -> (Club, Uuid, Uuid) {
    let club = club(test).await;
    let ngan = club.member("Ngân").await;
    let first = own(&club, "lan").await;
    assert_eq!(merges(&club, ngan, first).await.0, StatusCode::OK);
    club.gives(ngan, 400).await;
    let order = club.buys(ngan, 1_000_000).await;
    (club, ngan, order)
}

/// Email do nhân viên ghi thì hồ sơ là người đó: xoá theo email là hết sạch, đã gỡ tài khoản hay chưa. Email chưa ai kiểm: `review5.rs`.
#[tokio::test]
async fn xoa_theo_email_nhan_vien_ghi() {
    for detached in [false, true] {
        TestDatabase::run(async |test| {
            let (club, ngan, _) = &ngan(test).await;
            let uri = format!("/{ngan}");
            let mail = Some(json!({"email": "ngan@example.com"}));
            ok(club, "PATCH", &uri, "boss", mail).await;
            if detached {
                detaches(club, *ngan).await;
            }
            let people = club.modules().personal_data();
            let email = Subject::Email("ngan@example.com".to_owned());
            let export = people.subjects().export(&club.here, &email).await.unwrap();
            assert_eq!(export["customers"]["profiles"][0]["loyalty"]["points"], 500);
            people.subjects().erase(&club.here, &email).await.unwrap();
            assert_eq!(refused(club, "GET", &uri, "boss", None).await.0, 404);
            let read = club.here.db().read_latest();
            assert_eq!(read.find::<Entry>().count().await.unwrap(), 0);
            assert_eq!(read.find::<Member>().count().await.unwrap(), 0);
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn xoa_theo_id_ho_so() {
    TestDatabase::run(async |test| {
        let (club, ngan, _) = &ngan(test).await;
        let people = club.modules().personal_data();
        people.subjects().erase(&club.here, &Subject::Contact(*ngan)).await.unwrap();
        assert_eq!(refused(club, "GET", &format!("/{ngan}"), "boss", None).await.0, 404);
        let read = club.here.db().read_latest();
        assert_eq!(read.find::<Member>().count().await.unwrap(), 0);
    })
    .await
    .unwrap();
}

/// Hai tháng sau Ngân lập tài khoản mới (`minh`): gỡ tài khoản cũ khỏi hồ sơ cũ rồi gộp thì không mất gì.
#[tokio::test]
async fn tai_khoan_moi_giu_du_diem_va_hang() {
    TestDatabase::run(async |test| {
        let (club, old, order) = &ngan(test).await;
        let (old, order) = (*old, *order);
        let open = club.places(old, &[goods(100_000)], 50).await.unwrap();
        club.told(open).await;
        club.clock().set(at("2026-10-20T03:00:00Z"));
        let new = own(club, "minh").await;
        club.gives(new, 200).await;
        let (status, body) = merges(club, new, old).await;
        assert_eq!((status.as_u16(), &body["code"]), (409, &json!("customers.both_have_accounts")));
        // Xoá một bên để gộp được là làm mất điểm: phải nói rõ là chấp nhận.
        let lost = refused(club, "DELETE", &format!("/{old}"), "boss", None).await;
        assert_eq!((lost.0, lost.1.as_str()), (409, "customers.loyalty_would_be_lost"));
        detaches(club, old).await;
        assert_eq!(merges(club, new, old).await.0, StatusCode::OK);
        // Đơn đang dở của hồ sơ cũ huỷ sau khi gộp: điểm về đúng người, đúng hạn.
        club.cancels(open).await;
        let expected = [("2027-08-31".to_owned(), 500), ("2027-10-31".to_owned(), 200)];
        assert_eq!(buckets(club, new).await, expected);
        // Chi tiêu vẫn đủ mức Bạc lúc gộp (tháng 10) nên hạn giữ tính lại từ đó, như mọi lần xét.
        let seen = club.seen(new).await;
        assert_eq!(
            (&seen["measured"], &seen["tier"]["name"], &seen["tier"]["until"]),
            (&json!(1_000_000), &json!("Bạc"), &json!("2027-10-31"))
        );
        // Chính người đó thấy đủ.
        assert_eq!(ok(club, "GET", "/me/membership", "minh", None).await["points"], 700);
        // Đơn cũ trả hàng sau khi gộp: chỉ thu lại điểm của đúng đơn đó.
        club.returns(order, 0).await;
        assert_eq!(club.points(new).await, 600);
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
