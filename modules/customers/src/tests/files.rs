//! Nhập, xuất CSV: chạy thử, lỗi theo dòng, bỏ qua người đã có, không ghi nửa chừng, chặn công thức bảng tính.

use super::*;
use crate::entity::Customer;

async fn import(app: &TestApp, csv: &str, dry_run: bool) -> Value {
    let body = json!({"csv": csv, "source": "Thẻ khách hàng 2026", "dry_run": dry_run});
    ok(app, "POST", "/import", "boss", Some(body)).await
}

const FILE: &str = "name;phone;email;birth_date\nAda;0912345678;;\nBob;;BOB@example.com;1990-12-31\nCam;0912345670;cam@example.com;\n\
                    Dan;;dan@example.com;\nEve;;eve@example.com;";

#[tokio::test]
async fn chay_thu_roi_nhap() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        customer(&app, "boss", json!({"name": "Đã có", "phone": "0912345670"})).await;
        let expected = json!({"added": 4, "existing": 1});
        assert_eq!(import(&app, FILE, true).await, expected);
        assert_eq!(rows::<Customer>(&app).await.len(), 1, "a dry run adds nobody");
        assert_eq!(import(&app, FILE, false).await, expected);
        assert_eq!(import(&app, FILE, false).await, json!({"added": 0, "existing": 5}));
        let found =
            ok(&app, "POST", "/search", "boss", Some(json!({"q": "bob@example.com"}))).await;
        let bob = &found[0];
        assert_eq!(
            (&bob["source"], &bob["source_note"]),
            (&json!("import"), &json!("Thẻ khách hàng 2026"))
        );
        assert_eq!(
            (&bob["birth_date"], &bob["possible_duplicate"]),
            (&json!("1990-12-31"), &json!(false))
        );
        // Không đụng hồ sơ đã có.
        assert_eq!(
            names(&ok(&app, "POST", "/search", "boss", Some(json!({"q": "0912345670"}))).await),
            ["Đã có"]
        );
        let events = super::customers::kit::events(&app, "customers_events").await;
        assert!(
            events
                .iter()
                .all(|(_, payload)| !payload.contains("example.com") && !payload.contains("Ada"))
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dong_sai_thi_khong_ghi_ai() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let send = async |csv: &str| {
            let body = json!({"csv": csv, "source": "x"});
            refused(&app, "POST", "/import", "boss", Some(body)).await.2
        };
        let csv = "name,email,phone\nAda,ada@example.com,\n,bad,1\nBob,,\nCam,ADA@example.com,";
        let expected = [
            "lines.3.name:length",
            "lines.3.email:email",
            "lines.3.phone:phone",
            "lines.4.email:required",
            "lines.5.email:repeated",
        ];
        assert_eq!(send(csv).await, expected);
        assert_eq!(send("name,email,status\nAda,a@example.com,active").await, ["lines.1:columns"]);
        assert_eq!(send("email\na@example.com").await, ["lines.1:columns"]);
        assert_eq!(send("name,email\n").await, ["csv:empty"]);
        assert_eq!(send("name,email\n\"Ada,a@example.com").await, ["lines.2:quote"]);
        let many: String = (0..5001).map(|n| format!("N,n{n}@example.com\n")).collect();
        assert_eq!(send(&format!("name,email\n{many}")).await, ["csv:too_long"]);
        let silent = refused(
            &app,
            "POST",
            "/import",
            "boss",
            Some(json!({"csv": "name,email\nA,a@example.com", "source": " "})),
        );
        assert_eq!(silent.await.2, ["source:length"]);
        assert!(rows::<Customer>(&app).await.is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xuat_dung_nguoi_chan_cong_thuc() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let ada = customer(
            &app,
            "boss",
            json!({"name": "=1+1", "email": "ada@example.com", "phone": "0912345678"}),
        )
        .await;
        customer(&app, "boss", json!({"name": "Bob"})).await;
        let group =
            text(&ok(&app, "POST", "/groups", "boss", Some(json!({"name": "Sỉ"}))).await["id"]);
        ok(&app, "POST", &format!("/groups/{group}/members"), "boss", Some(json!({"add": [ada]})))
            .await;
        for name in ["VIP", "Quen"] {
            let label = text(
                &ok(&app, "POST", "/labels", "boss", Some(json!({ "name": name }))).await["id"],
            );
            ok(
                &app,
                "POST",
                &format!("/labels/{label}/members"),
                "boss",
                Some(json!({"add": [ada]})),
            )
            .await;
        }
        let file = async |query: &str| {
            let answer =
                app.get(&format!("{API}/export{query}")).token("boss").send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            assert_eq!(answer.header("cache-control"), "no-store");
            answer.text().to_owned()
        };
        let all = file("").await;
        assert_eq!(all.lines().count(), 3);
        assert!(all.contains("\"'=1+1\",\"ada@example.com\",\"'+84912345678\""), "{all}");
        assert!(all.contains("\"Sỉ\",\"VIP; Quen\",\"staff\""), "{all}");
        assert_eq!(file(&format!("?group_id={group}")).await.lines().count(), 2);
        assert_eq!(file("?status=blocked").await.lines().count(), 1);
        assert_eq!(file("?from=2999-01-01T00:00:00Z").await.lines().count(), 1);
        assert_eq!(file("?to=2999-01-01T00:00:00Z").await.lines().count(), 3);
    })
    .await
    .unwrap();
}
