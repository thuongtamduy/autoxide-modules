//! Test người duyệt: quyết định, báo vi phạm và yêu cầu gỡ có hạn, gỡ vì vi phạm, chặn theo ngưỡng, quyền, tool MCP.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::tool;
use serde_json::{Value, json};
use uuid::Uuid;

use super::comments::*;
use super::*;

const REPORTS: &str = "/engage/comment-reports";

fn taken(basis: &str) -> Option<Value> {
    Some(json!({"verdict": "take_down", "basis": basis}))
}

#[tokio::test]
async fn ba_nguoi_bao_thi_an_toi_khi_duyet() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        let comment = trusted(&app, "lan", LAN, "Lan", &entry).await;
        // Một người báo nhiều lần chỉ tính một; người không đăng nhập cũng báo được.
        let home = "192.0.2.1";
        for (who, ip) in [("minh", home), ("minh", "192.0.2.2"), ("", home), ("", home)] {
            assert_eq!(report(&app, who, ip, &comment).await, StatusCode::ACCEPTED);
        }
        // Cùng một mạng (nhiều tài khoản, hay cùng khối /48 của IPv6) vào hàng việc nhưng không đủ để tự ẩn.
        report(&app, "hoa", home, &comment).await;
        for ip in ["2001:db8:1:1::1", "2001:db8:1:2::1"] {
            report(&app, "", ip, &comment).await;
        }
        assert_eq!(row(&app, &comment).await.unwrap().open_reports, 5);
        assert_eq!(shown(&app, &entry).await.len(), 1, "two networks are not enough");
        report(&app, "", "198.51.100.7", &comment).await;
        assert!(shown(&app, &entry).await.is_empty());
        let hidden = row(&app, &comment).await.unwrap();
        assert_eq!(
            (hidden.status.as_str(), hidden.held_for.as_deref()),
            ("pending", Some("reports"))
        );
        assert_counts(&app).await;
        // Đang ẩn: người ngoài không báo tiếp được, không biết nó còn đó.
        let missing = (StatusCode::NOT_FOUND, "engage.comment_not_found");
        let uri = format!("/engage/public/comments/{comment}/reports");
        refused(&app, "POST", &uri, "boss", Some(json!({"reason": "spam"})), missing).await;
        // Người viết không sửa được chữ đang bị xem xét.
        let locked = (StatusCode::CONFLICT, "engage.comment_not_editable");
        let own = format!("/engage/public/comments/{comment}");
        refused(&app, "PATCH", &own, "lan", Some(json!({"body": "Sạch sẽ"})), locked).await;

        // Hàng việc: đủ sáu việc, hạn 48 giờ.
        let queue = ok(&app, "GET", REPORTS, "boss", None).await;
        assert_eq!(queue.as_array().unwrap().len(), 6);
        for item in queue.as_array().unwrap() {
            let at = |field: &str| Timestamp::parse_rfc3339(item[field].as_str().unwrap()).unwrap();
            assert_eq!(at("due_at").since(at("received_at")), Duration::from_hours(48));
            assert_eq!(item["overdue"], false);
        }
        // Bác: hiện lại, đóng hết; báo thêm vào hàng việc nhưng không tự ẩn nữa.
        moderate(&app, &comment, "approve").await;
        assert_eq!(shown(&app, &entry).await.len(), 1);
        assert_eq!(ok(&app, "GET", REPORTS, "boss", None).await, json!([]));
        let closed = ok(&app, "GET", &format!("{REPORTS}?status=dismissed"), "boss", None).await;
        assert_eq!(closed.as_array().unwrap().len(), 6);
        for (who, ip) in [("minh", home), ("", "198.51.100.7"), ("hoa", "203.0.113.9")] {
            report(&app, who, ip, &comment).await;
        }
        assert_eq!(shown(&app, &entry).await.len(), 1);
        assert_eq!(ok(&app, "GET", REPORTS, "boss", None).await.as_array().unwrap().len(), 3);
        // Từ chối: đóng việc là "đúng".
        moderate(&app, &comment, "reject").await;
        let upheld = ok(&app, "GET", &format!("{REPORTS}?status=upheld"), "boss", None).await;
        assert_eq!(upheld.as_array().unwrap().len(), 3);
        assert_eq!(row(&app, &comment).await.unwrap().open_reports, 0);
        assert_counts(&app).await;
        // Lý do lạ; ô bẫy có chữ: như đã nhận mà không ghi gì.
        let other = write(&app, "lan", &entry, "Bình luận khác").await;
        let uri = format!("/engage/public/comments/{other}/reports");
        let (status, _) = call(&app, "POST", &uri, "", Some(json!({"reason": "ghét"}))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let trap = Some(json!({"reason": "spam", "website": "x"}));
        ok(&app, "POST", &uri, "", trap).await;
        assert_eq!(row(&app, &other).await.unwrap().open_reports, 0);
    })
    .await
    .unwrap();
}

/// Ba người báo cùng lúc: đếm đủ ba, ẩn đúng một lần.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bao_dong_thoi_khong_mat_bao_cao_nao() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        let comment = trusted(&app, "lan", LAN, "Lan", &entry).await;
        tokio::join!(
            report(&app, "minh", "192.0.2.1", &comment),
            report(&app, "hoa", "192.0.2.2", &comment),
            report(&app, "boss", "192.0.2.3", &comment),
        );
        let hidden = row(&app, &comment).await.unwrap();
        assert_eq!((hidden.open_reports, hidden.status.as_str()), (3, "pending"));
        let log = format!("/engage/comment-actions?comment_id={comment}");
        let log = ok(&app, "GET", &log, "boss", None).await;
        let hides = log
            .as_array()
            .unwrap()
            .iter()
            .filter(|line| line["action"] == "hidden_by_reports" && line["actor_kind"] == "system")
            .count();
        assert_eq!(hides, 1);
        assert_counts(&app).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn yeu_cau_cua_co_quan_co_han_6_va_24_gio() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(app.clock().now());
        let entry = published(&app, "boss", "bai", None).await;
        let comment = trusted(&app, "lan", LAN, "Lan", &entry).await;
        report(&app, "minh", "192.0.2.1", &comment).await;
        let uri = format!("/engage/comments/{comment}/takedown-requests");
        let ask = |source: &str, urgent: bool| {
            Some(json!({"source": source, "urgent": urgent, "reason": "illegal", "reference": "12/CV-A05"}))
        };
        ok(&app, "POST", &uri, "boss", ask("authority", false)).await;
        ok(&app, "POST", &uri, "boss", ask("authority", true)).await;
        // Việc gấp nhất đứng đầu.
        let queue = ok(&app, "GET", REPORTS, "boss", None).await;
        let hours: Vec<i64> = queue
            .as_array()
            .unwrap()
            .iter()
            .map(|item| {
                let at =
                    |field: &str| Timestamp::parse_rfc3339(item[field].as_str().unwrap()).unwrap();
                at("due_at").since(at("received_at")).as_hours()
            })
            .collect();
        assert_eq!(hours, [6, 24, 48]);
        // Trang nhỏ vẫn đúng thứ tự.
        let page = app.get(&format!("/api/v1{REPORTS}?limit=1")).token("boss").send().await.unwrap();
        let cursor = page.json()["pagination"]["next_cursor"].as_str().unwrap().to_owned();
        let next = ok(&app, "GET", &format!("{REPORTS}?limit=1&cursor={cursor}"), "boss", None).await;
        assert_eq!(next[0]["id"], queue[1]["id"]);
        app.clock().advance(Duration::from_hours(7));
        assert_eq!(ok(&app, "GET", REPORTS, "boss", None).await[0]["overdue"], true);

        // Thiếu số văn bản, "khẩn" mà không phải cơ quan, giờ nhận ở tương lai.
        for bad in [
            json!({"source": "authority", "reason": "illegal"}),
            json!({"source": "self_found", "urgent": true, "reason": "illegal"}),
            json!({"source": "self_found", "reason": "illegal", "received_at": "2099-01-01T00:00:00Z"}),
        ] {
            let (status, answer) = call(&app, "POST", &uri, "boss", Some(bad)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        }
        // Bác yêu cầu của cơ quan thì phải ghi lý do.
        let decide = format!("/engage/comments/{comment}/moderate");
        let (status, answer) =
            call(&app, "POST", &decide, "boss", Some(json!({"verdict": "approve"}))).await;
        assert_eq!((status, &answer["errors"][0]["field"]), (StatusCode::UNPROCESSABLE_ENTITY, &json!("reason")));
        // Từ chối hay spam sẽ đóng yêu cầu mà không giữ bản gốc, không tính vi phạm: không cho, kể cả khi người viết đã xoá.
        let asked = (StatusCode::CONFLICT, "engage.comment_takedown_requested");
        for verdict in ["reject", "spam"] {
            refused(&app, "POST", &decide, "boss", Some(json!({ "verdict": verdict })), asked).await;
        }
        ok(&app, "DELETE", &format!("/engage/public/comments/{comment}"), "lan", None).await;
        refused(&app, "POST", &decide, "boss", Some(json!({"verdict": "reject"})), asked).await;
        // Gỡ phải ghi căn cứ.
        let (status, answer) =
            call(&app, "POST", &decide, "boss", Some(json!({"verdict": "take_down"}))).await;
        assert_eq!((status, &answer["errors"][0]["field"]), (StatusCode::UNPROCESSABLE_ENTITY, &json!("basis")));
        ok(&app, "POST", &decide, "boss", taken("Công văn 12/CV-A05")).await;
        assert!(shown(&app, &entry).await.is_empty(), "gone at once");
        assert_eq!(ok(&app, "GET", REPORTS, "boss", None).await, json!([]));
        let kept = row(&app, &comment).await.unwrap();
        assert!(kept.kept_until.is_some() && !kept.body.is_empty());
        let user = Uuid::from_u128(LAN);
        let commenter = ok(&app, "GET", &format!("/engage/commenters/{user}"), "boss", None).await;
        assert_eq!(commenter["violations_30_days"], 1);
    })
    .await
    .unwrap();
}

/// Bác yêu cầu gỡ trên bình luận vốn đã là spam: giữ nguyên kèm lý do, không phải cho nó hiện ra.
#[tokio::test]
async fn bac_yeu_cau_go_tren_binh_luan_da_an() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        let comment = trusted(&app, "lan", LAN, "Lan", &entry).await;
        moderate(&app, &comment, "spam").await;
        let ask = json!({"source": "authority", "reason": "illegal", "reference": "CV 1"});
        let request = format!("/engage/comments/{comment}/takedown-requests");
        ok(&app, "POST", &request, "boss", Some(ask)).await;
        let decide = format!("/engage/comments/{comment}/moderate");
        let (status, answer) =
            call(&app, "POST", &decide, "boss", Some(json!({"verdict": "spam"}))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        let after = moderate(&app, &comment, "spam").await;
        assert_eq!((&after["status"], &after["open_reports"]), (&json!("spam"), &json!(0)));
        let closed = ok(&app, "GET", &format!("{REPORTS}?status=dismissed"), "boss", None).await;
        assert_eq!(closed.as_array().unwrap().len(), 1);
        let log = format!("/engage/comment-actions?comment_id={comment}");
        let log = ok(&app, "GET", &log, "boss", None).await;
        assert_eq!(
            (&log[0]["action"], &log[0]["reason"]),
            (&json!("reports_dismissed"), &json!("Đã xem."))
        );
        assert!(shown(&app, &entry).await.is_empty());
    })
    .await
    .unwrap();
}

/// Trần số lần báo: theo mạng, và theo tài khoản khi đổi mạng liên tục.
#[tokio::test]
async fn bao_qua_nhieu_thi_429() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(app.clock().now());
        let entry = published(&app, "boss", "bai", None).await;
        let comment = trusted(&app, "lan", LAN, "Lan", &entry).await;
        for n in 0..20 {
            let ip = format!("192.0.2.{n}");
            assert_eq!(report(&app, "minh", &ip, &comment).await, StatusCode::ACCEPTED);
            assert_eq!(report(&app, "", "198.51.100.1", &comment).await, StatusCode::ACCEPTED);
        }
        let full = StatusCode::TOO_MANY_REQUESTS;
        assert_eq!(report(&app, "minh", "203.0.113.1", &comment).await, full);
        assert_eq!(report(&app, "", "198.51.100.1", &comment).await, full);
        assert_eq!(report(&app, "hoa", "203.0.113.1", &comment).await, StatusCode::ACCEPTED);
        // Đổi tên: mười lần mỗi ngày (một lần đã dùng lúc chuẩn bị).
        let me = "/engage/public/comments/me";
        for n in 0..9 {
            ok(&app, "PUT", me, "lan", Some(json!({"display_name": format!("Lan {n}")}))).await;
        }
        let (status, _) = call(&app, "PUT", me, "lan", Some(json!({"display_name": "Nữa"}))).await;
        assert_eq!(status, full);
    })
    .await
    .unwrap();
}

/// Tự xoá hết bình luận rồi vẫn bị thấy và bị chặn được.
#[tokio::test]
async fn tu_xoa_het_van_chan_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        let comment = trusted(&app, "lan", LAN, "Lan", &entry).await;
        ok(&app, "DELETE", &format!("/engage/public/comments/{comment}"), "lan", None).await;
        let blocks = format!("/engage/commenters/{}/blocks", Uuid::from_u128(LAN));
        ok(&app, "POST", &blocks, "boss", Some(json!({"reason": "Quấy rối"}))).await;
    })
    .await
    .unwrap();
}

/// Báo cáo mới tới sau khi người duyệt mở bình luận: quyết định trên bản cũ bị 412, không đóng việc họ chưa thấy.
#[tokio::test]
async fn quyet_dinh_tren_ban_cu_khong_dong_viec_moi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(app.clock().now());
        let entry = published(&app, "boss", "bai", None).await;
        let comment = trusted(&app, "lan", LAN, "Lan", &entry).await;
        let uri = format!("/api/v1/engage/comments/{comment}");
        let seen = app.get(&uri).token("boss").send().await.unwrap().header("etag").to_owned();
        app.clock().advance(Duration::from_mins(1));
        report(&app, "minh", "192.0.2.1", &comment).await;
        let decide = |version: Option<&str>| {
            let request = app.post(&format!("{uri}/moderate")).token("boss");
            let request = match version {
                Some(version) => request.header("if-match", version),
                None => request,
            };
            request.json(json!({"verdict": "approve"})).send()
        };
        assert_eq!(
            decide(Some(&seen)).await.unwrap().status_code(),
            StatusCode::PRECONDITION_FAILED
        );
        assert_eq!(decide(None).await.unwrap().status_code(), StatusCode::PRECONDITION_REQUIRED);
        assert_eq!(row(&app, &comment).await.unwrap().open_reports, 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn binh_luan_da_go_bi_giu_24_thang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        let comment = trusted(&app, "lan", LAN, "Lan", &entry).await;
        ready(&app, &app.default_tenant(), "minh", MINH, "Minh").await;
        let answer = reply(&app, "minh", &entry, &comment, "Trả lời").await;
        moderate(&app, &answer, "approve").await;
        moderate(&app, &comment, "take_down").await;
        // Chỗ giữ không có chữ, không nói vì sao.
        let roots = shown(&app, &entry).await;
        assert_eq!((&roots[0]["state"], &roots[0]["body"]), (&json!("hidden"), &Value::Null));
        // Người viết biết bị gỡ và căn cứ; không xoá được. Người có quyền xoá cũng không, và không lách được qua từ chối.
        let mine = ok(&app, "GET", "/engage/public/comments/mine", "lan", None).await;
        assert_eq!(
            (&mine[0]["state"], &mine[0]["basis"]),
            (&json!("removed"), &json!("Luật 116/2025/QH15"))
        );
        assert_eq!((&mine[0]["body"], &mine[0]["body_html"]), (&json!(""), &json!("")));
        let kept = (StatusCode::CONFLICT, "engage.comment_kept_by_law");
        let own = format!("/engage/public/comments/{comment}");
        refused(&app, "DELETE", &own, "lan", None, kept).await;
        let admin = format!("/engage/comments/{comment}");
        refused(&app, "DELETE", &admin, "boss", None, kept).await;
        for verdict in ["reject", "spam"] {
            let decide = format!("{admin}/moderate");
            refused(&app, "POST", &decide, "boss", Some(json!({ "verdict": verdict })), kept).await;
        }
        // Khôi phục được (khiếu nại đúng), nhưng bản gốc vẫn bị giữ: khôi phục rồi từ chối rồi xoá cũng không mất dấu.
        assert_eq!(moderate(&app, &comment, "approve").await["status"], "published");
        assert_eq!(shown(&app, &entry).await[0]["state"], "published");
        moderate(&app, &comment, "reject").await;
        refused(&app, "DELETE", &admin, "boss", None, kept).await;
        // Người viết xoá: biến khỏi website, chữ còn cho người có quyền.
        ok(&app, "DELETE", &own, "lan", None).await;
        let still = ok(&app, "GET", &admin, "boss", None).await;
        assert_eq!(
            (&still["status"], still["body"].as_str().unwrap().is_empty()),
            (&json!("deleted"), false)
        );
        // Nhật ký đủ các bước, không chứa chữ của bình luận.
        let log = format!("/engage/comment-actions?comment_id={comment}&order=asc");
        let log = ok(&app, "GET", &log, "boss", None).await;
        let actions: Vec<&str> =
            log.as_array().unwrap().iter().map(|line| line["action"].as_str().unwrap()).collect();
        assert_eq!(
            actions,
            ["submitted", "approved", "taken_down", "restored", "rejected", "deleted_by_author"]
        );
        assert!(!log.to_string().contains("mình là Lan"));
        assert_counts(&app).await;
    })
    .await
    .unwrap();
}

/// Người viết xoá trong lúc đang bị báo: biến khỏi website ngay, chữ ở lại tới khi có quyết định.
#[tokio::test]
async fn xoa_khi_dang_bi_bao_khong_tron_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        trusted(&app, "lan", LAN, "Lan", &entry).await;
        let (bad, fine) = (
            write(&app, "lan", &entry, "Chữ vi phạm").await,
            write(&app, "lan", &entry, "Vô tội").await,
        );
        for comment in [&bad, &fine] {
            report(&app, "minh", "192.0.2.1", comment).await;
            ok(&app, "DELETE", &format!("/engage/public/comments/{comment}"), "lan", None).await;
            assert_eq!(row(&app, comment).await.unwrap().open_reports, 1);
        }
        assert_eq!(shown(&app, &entry).await.len(), 1);
        // Còn việc thì chưa xoá hẳn được.
        let busy = (StatusCode::CONFLICT, "engage.comment_has_open_reports");
        refused(&app, "DELETE", &format!("/engage/comments/{bad}"), "boss", None, busy).await;
        // Vi phạm: gỡ, giữ lại, tính vào tài khoản.
        moderate(&app, &bad, "take_down").await;
        let commenter = format!("/engage/commenters/{}", Uuid::from_u128(LAN));
        assert_eq!(ok(&app, "GET", &commenter, "boss", None).await["violations_30_days"], 1);
        // Không vi phạm: chữ và người viết biến mất theo ý họ.
        moderate(&app, &fine, "approve").await;
        let gone = row(&app, &fine).await.unwrap();
        assert_eq!(
            (gone.status.as_str(), gone.body.as_str(), gone.author_id),
            ("deleted", "", None)
        );
        let nothing = (StatusCode::CONFLICT, "engage.comment_text_deleted");
        let decide = format!("/engage/comments/{fine}/moderate");
        refused(&app, "POST", &decide, "boss", Some(json!({"verdict": "approve"})), nothing).await;
        assert_counts(&app).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nguong_vi_pham_de_nghi_chan_va_chan_co_han() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(app.clock().now());
        let entry = published(&app, "boss", "bai", None).await;
        trusted(&app, "lan", LAN, "Lan", &entry).await;
        let user = Uuid::from_u128(LAN);
        let commenter = format!("/engage/commenters/{user}");
        let mut last = String::new();
        for n in 0..3 {
            let before = ok(&app, "GET", &commenter, "boss", None).await;
            assert_eq!(
                (&before["block_suggested"], &before["violations_30_days"]),
                (&json!(false), &json!(n))
            );
            last = write(&app, "lan", &entry, &format!("Vi phạm {n}")).await;
            moderate(&app, &last, "take_down").await;
        }
        let now = ok(&app, "GET", &commenter, "boss", None).await;
        assert_eq!((&now["block_suggested"], &now["suggested_days"]), (&json!(true), &json!(60)));
        // Vi phạm rồi thì bình luận sau phải chờ duyệt lại.
        let held = write(&app, "lan", &entry, "Lần này ngoan").await;
        assert_eq!(row(&app, &held).await.unwrap().status, "pending");
        // Khôi phục một cái là bớt một lần.
        moderate(&app, &last, "approve").await;
        assert_eq!(ok(&app, "GET", &commenter, "boss", None).await["block_suggested"], false);

        let blocks = format!("{commenter}/blocks");
        for bad in [
            json!({"days": 181, "reason": "x"}),
            json!({"days": 0, "reason": "x"}),
            json!({"reason": " "}),
        ] {
            let (status, _) = call(&app, "POST", &blocks, "boss", Some(bad)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        }
        let week = Some(json!({"days": 7, "reason": "Vi phạm nhiều lần"}));
        ok(&app, "POST", &blocks, "boss", week.clone()).await;
        let twice = (StatusCode::CONFLICT, "engage.commenter_already_blocked");
        refused(&app, "POST", &blocks, "boss", week, twice).await;
        let uri = format!("/engage/public/entries/{entry}/comments");
        let blocked = (StatusCode::FORBIDDEN, "engage.commenter_blocked");
        refused(&app, "POST", &uri, "lan", Some(json!({"body": "Cho nói"})), blocked).await;
        let own = format!("/engage/public/comments/{held}");
        refused(&app, "PATCH", &own, "lan", Some(json!({"body": "Sửa"})), blocked).await;
        assert_eq!(
            ok(&app, "GET", "/engage/public/comments/me", "lan", None).await["blocked"],
            true
        );
        ok(&app, "DELETE", &own, "lan", None).await;
        // Hết hạn thì tự hết hiệu lực; chặn vô thời hạn thì tới khi bỏ.
        app.clock().advance(Duration::from_days(7));
        ok(&app, "POST", &uri, "lan", Some(json!({"body": "Đã về"}))).await;
        let forever = Some(json!({"reason": "Theo công văn", "by_authority": true}));
        let block = id(&ok(&app, "POST", &blocks, "boss", forever).await);
        app.clock().advance(Duration::from_days(400));
        refused(&app, "POST", &uri, "lan", Some(json!({"body": "Còn không"})), blocked).await;
        let lift = format!("/engage/comment-blocks/{block}/lift");
        let lifted =
            ok(&app, "POST", &lift, "boss", Some(json!({"reason": "Khiếu nại đúng"}))).await;
        assert_eq!(lifted["active"], false);
        ok(&app, "POST", &uri, "lan", Some(json!({"body": "Cảm ơn"}))).await;
        let active = ok(&app, "GET", "/engage/comment-blocks?active=true", "boss", None).await;
        assert_eq!(active, json!([]));
        let ended = ok(&app, "GET", "/engage/comment-blocks?active=false", "boss", None).await;
        assert_eq!(ended.as_array().unwrap().len(), 2);
    })
    .await
    .unwrap();
}

/// Khoá tạm đủ ba lần theo yêu cầu cơ quan mà còn vi phạm: đề nghị vô thời hạn. Mười lần / 90 ngày: tối đa 180 ngày.
#[tokio::test]
async fn nguong_nang_hon() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(app.clock().now());
        let entry = published(&app, "boss", "bai", None).await;
        trusted(&app, "lan", LAN, "Lan", &entry).await;
        let commenter = format!("/engage/commenters/{}", Uuid::from_u128(LAN));
        for n in 0..10 {
            let bad = write(&app, "lan", &entry, &format!("Vi phạm {n}")).await;
            moderate(&app, &bad, "take_down").await;
            // Trải ra hơn 30 ngày: ngưỡng 90 ngày mới là cái đang xét.
            app.clock().advance(Duration::from_days(5));
        }
        let now = ok(&app, "GET", &commenter, "boss", None).await;
        assert_eq!((&now["violations_90_days"], &now["suggested_days"]), (&json!(10), &json!(180)));
        // Viết trước các lần khoá mà gỡ sau thì không phải "còn vi phạm sau khi bị khoá".
        let earlier = write(&app, "lan", &entry, "Viết từ trước").await;
        for _ in 0..3 {
            let day = json!({"days": 1, "reason": "Công văn", "by_authority": true});
            ok(&app, "POST", &format!("{commenter}/blocks"), "boss", Some(day)).await;
            app.clock().advance(Duration::from_days(2));
        }
        moderate(&app, &earlier, "take_down").await;
        assert_eq!(ok(&app, "GET", &commenter, "boss", None).await["suggested_days"], 180);
        let bad = write(&app, "lan", &entry, "Lại vi phạm").await;
        moderate(&app, &bad, "take_down").await;
        let now = ok(&app, "GET", &commenter, "boss", None).await;
        assert_eq!((&now["block_suggested"], &now["suggested_days"]), (&json!(true), &Value::Null));
    })
    .await
    .unwrap();
}

/// Mỗi việc đúng một permission: người chỉ đọc không quyết được, người duyệt không chặn, không xoá được.
#[tokio::test]
async fn moi_viec_dung_mot_quyen() {
    TestDatabase::run(async |test| {
        let app = builder(test)
            .user("boss", BOSS, &ALL)
            .user("lan", LAN, &[])
            .user("reader", 11, &["engage.comments.read"])
            .user("mod", 12, &["engage.comments.read", "engage.comments.moderate"])
            .user("blind", 14, &["engage.comments.moderate", "engage.comments.manage"])
            .user("manager", 13, &["engage.comments.read", "engage.comments.manage"])
            .build()
            .await
            .unwrap();
        turn_on(&app, "boss").await;
        let entry = published(&app, "boss", "bai", None).await;
        let comment = trusted(&app, "lan", LAN, "Lan", &entry).await;
        let user = Uuid::from_u128(LAN);
        let one = format!("/engage/comments/{comment}");
        let decide = Some(json!({"verdict": "reject"}));
        let ask = Some(json!({"source": "self_found", "reason": "spam"}));
        let block = Some(json!({"reason": "x y"}));
        let close = Some(json!({"closed": true}));
        // (cách gọi, thân, ai được phép)
        let commands: [(&str, String, Option<Value>, &[&str]); 5] = [
            ("POST", format!("{one}/moderate"), decide, &["mod"]),
            ("POST", format!("{one}/takedown-requests"), ask, &["mod"]),
            ("POST", format!("/engage/commenters/{user}/blocks"), block, &["manager"]),
            ("PUT", format!("/engage/comment-threads/{entry}"), close, &["manager"]),
            ("DELETE", one.clone(), None, &[]),
        ];
        for (method, uri, body, allowed) in commands {
            for who in ["lan", "reader", "mod", "manager", "blind"] {
                // Không có quyền đọc thì cũng không duyệt / chặn được: câu trả lời mang chữ và người viết.
                if who == "blind" && method == "PUT" {
                    continue;
                }
                if !allowed.contains(&who) {
                    let denied = (StatusCode::FORBIDDEN, "permission_denied");
                    refused(&app, method, &uri, who, body.clone(), denied).await;
                }
            }
            for who in allowed {
                ok(&app, method, &uri, who, body.clone()).await;
            }
        }
        for uri in [
            one.as_str(),
            "/engage/comments",
            REPORTS,
            "/engage/comment-actions",
            "/engage/comment-blocks",
            "/engage/comment-threads",
            &format!("/engage/commenters/{user}"),
        ] {
            refused(&app, "GET", uri, "lan", None, (StatusCode::FORBIDDEN, "permission_denied"))
                .await;
            ok(&app, "GET", uri, "reader", None).await;
        }
    })
    .await
    .unwrap();
}

/// Xoá hẳn: bình luận có trả lời chỉ mất chữ; không có thì mất dòng. Nhật ký ở lại.
#[tokio::test]
async fn xoa_han_giu_nhat_ky() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        let root = trusted(&app, "lan", LAN, "Lan", &entry).await;
        let answer = reply(&app, "lan", &entry, &root, "Tự trả lời").await;
        for comment in [&root, &answer] {
            ok(&app, "DELETE", &format!("/engage/comments/{comment}"), "boss", None).await;
            assert_counts(&app).await;
        }
        assert_eq!(row(&app, &root).await.unwrap().body, "");
        assert!(row(&app, &answer).await.is_none());
        assert!(shown(&app, &entry).await.is_empty());
        let log = format!("/engage/comment-actions?comment_id={answer}");
        assert_eq!(ok(&app, "GET", &log, "boss", None).await[0]["action"], "deleted");
    })
    .await
    .unwrap();
}

/// Tool MCP cùng kết quả và cùng quyền với REST; không có tool viết bình luận.
#[tokio::test]
async fn tool_mcp_cung_ket_qua_voi_rest() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        ready(&app, &app.default_tenant(), "lan", LAN, "Lan").await;
        let comment = write(&app, "lan", &entry, "Chờ duyệt").await;
        let client = app.mcp("boss").await.unwrap();
        let run = async |name: &str, input: Value| {
            let answer = client.call_tool(tool(name, input)).await.unwrap();
            assert_ne!(answer.is_error, Some(true), "{name}: {answer:?}");
            let content = answer.structured_content.unwrap();
            // Danh sách trả cả trang; một dòng thì lấy phần `data`.
            if content.get("pagination").is_some() { content } else { content["data"].clone() }
        };
        let queue = run("engage.list_comments", json!({"status": "pending"})).await;
        assert_eq!(queue["data"][0]["id"], json!(comment));
        let version = queue["data"][0]["version"].clone();
        let input = json!({"id": comment, "version": version, "verdict": "approve"});
        let decided = run("engage.moderate_comment", input).await;
        assert_eq!(decided["status"], "published", "{decided}");
        let rest = ok(&app, "GET", &format!("/engage/comments/{comment}"), "boss", None).await;
        assert_eq!(run("engage.get_comment", json!({"id": comment})).await, rest);

        let ask = json!({"comment_id": comment, "source": "authority", "urgent": true, "reason": "illegal", "reference": "CV 1"});
        assert_eq!(run("engage.request_comment_takedown", ask).await["urgent"], true);
        assert_eq!(run("engage.list_comment_reports", json!({})).await["data"][0]["status"], "open");
        let user = Uuid::from_u128(LAN);
        let down = json!({"id": comment, "version": "*", "verdict": "take_down", "basis": "CV 1"});
        run("engage.moderate_comment", down).await;
        assert_eq!(run("engage.get_commenter", json!({"user_id": user})).await["violations_30_days"], 1);
        let block = run("engage.block_commenter", json!({"user_id": user, "days": 3, "reason": "CV 1"})).await;
        assert_eq!(run("engage.list_comment_blocks", json!({"active": true})).await["data"][0]["id"], block["id"]);
        let lifted = run("engage.lift_comment_block", json!({"id": block["id"], "reason": "Xong"})).await;
        assert_eq!(lifted["active"], false);
        let closed = run("engage.set_post_comments_closed", json!({"entry_id": entry, "closed": true})).await;
        assert_eq!(closed["closed"], true);
        let thread = run("engage.list_comment_threads", json!({})).await["data"][0].clone();
        assert_eq!(thread["closed"], true);
        // Kèm phiên bản đã đọc như `If-Match`: bản đã cũ thì không ghi đè, bản mới nhất thì mở được.
        let open = |version: &Value| json!({"entry_id": entry, "closed": false, "version": version});
        let reopened = run("engage.set_post_comments_closed", open(&thread["version"])).await;
        assert_eq!(reopened["closed"], false);
        let stale = tool("engage.set_post_comments_closed", json!({"entry_id": entry, "closed": true, "version": thread["version"]}));
        let answer = client.call_tool(stale).await.unwrap();
        assert_eq!(answer.is_error, Some(true));
        assert!(format!("{answer:?}").contains("precondition_failed"), "{answer:?}");
        assert!(!run("engage.list_comment_actions", json!({})).await["data"].as_array().unwrap().is_empty());
        // Bản đã gỡ: tool xoá cũng bị luật giữ chặn.
        let delete = json!({"id": comment, "version": "*"});
        let answer = client.call_tool(tool("engage.delete_comment", delete)).await.unwrap();
        assert_eq!(answer.is_error, Some(true));
        assert!(format!("{answer:?}").contains("engage.comment_kept_by_law"), "{answer:?}");
        // Người không quyền: không thấy tool, gọi thẳng cũng bị từ chối.
        let reader = app.mcp("lan").await.unwrap();
        let denied = reader.call_tool(tool("engage.list_comments", json!({}))).await;
        assert!(denied.is_err() || denied.is_ok_and(|answer| answer.is_error == Some(true)));
    })
    .await
    .unwrap();
}
