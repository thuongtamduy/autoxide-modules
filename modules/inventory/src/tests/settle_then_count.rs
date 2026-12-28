//! Sổ bị sửa ở phiếu chuyển giữa lúc đếm và lúc chốt: chốt không được sửa thêm lần nữa.

use autoxide_testkit::MemoryStorage;

use self::kit::Storage;
use super::*;

#[cfg(test)]
mod kit {
    pub(super) use autoxide_kernel::unstable::storage::Storage;
}

struct W {
    app: TestApp,
    a: String,
    b: String,
    pan: String,
}

impl W {
    async fn new(test: &TestDatabase) -> W {
        let app = builder(test)
            .publish_users()
            .provide::<dyn Storage>(Arc::new(MemoryStorage::new()))
            .build()
            .await
            .unwrap();
        let a = warehouse(&app, "A", json!({})).await;
        let b = warehouse(&app, "B", json!({})).await;
        let pan = goods(&app, "CHAO").await;
        post(&app, receipt(&a, &pan, 20)).await;
        W { app, a, b, pan }
    }
    async fn send(&self, quantity: i64) -> Value {
        let body = json!({"from_warehouse_id": self.a, "to_warehouse_id": self.b,
            "lines": [{"variant_id": self.pan, "quantity": quantity}]});
        ok(&self.app, "ada", "POST", "/transfers", Some(body)).await
    }
    async fn receive(&self, sent: &Value, received: i64) {
        let body = json!({"lines": [{"line_id": sent["lines"][0]["id"], "received": received}], "accept_extra": true});
        ok(&self.app, "ada", "POST", &format!("/transfers/{}/receive", id(sent)), Some(body)).await;
    }
    async fn settle(&self, sent: &Value, body: Value) {
        ok(&self.app, "ada", "POST", &format!("/transfers/{}/settle", id(sent)), Some(body)).await;
    }
    async fn count(&self, house: &str, real: i64) -> String {
        let made =
            ok(&self.app, "ada", "POST", "/counts", Some(json!({"warehouse_id": house}))).await;
        let own = format!("/counts/{}", id(&made));
        self.recount(&own, real).await;
        own
    }
    async fn recount(&self, own: &str, real: i64) {
        let body = json!({"lines": [{"variant_id": self.pan, "counted": real}]});
        ok(&self.app, "ada", "PUT", &format!("{own}/lines"), Some(body)).await;
    }
    async fn on_hand(&self, house: &str) -> i64 {
        numbers(&self.app, house, &self.pan).await.0
    }
    /// Chốt: qua thì số phải bằng hàng thật; 409 `corrected_since_counted` thì đếm lại rồi chốt cũng phải ra hàng thật.
    async fn close(&self, house: &str, own: &str, real: i64) {
        let uri = format!("/inventory{own}/post");
        let (status, answer) = call(&self.app, "ada", "POST", &uri, "*", Some(json!({}))).await;
        let code = answer["code"].as_str().unwrap_or("-").to_owned();
        if code == "inventory.corrected_since_counted" {
            self.recount(own, real).await;
            ok(&self.app, "ada", "POST", &format!("{own}/post"), Some(json!({}))).await;
        }
        let last = self.on_hand(house).await;
        audit(&self.app).await;
        assert_eq!(last, real, "sổ khác hàng thật (chốt {status} {code})");
    }
    async fn export(&self) -> String {
        let (_, made) = call(
            &self.app,
            "ada",
            "POST",
            "/kernel/exports",
            "*",
            Some(json!({"exporter": "inventory.stock"})),
        )
        .await;
        let own = format!("/kernel/exports/{}", id(&made["data"]));
        drain(&self.app).await;
        let file =
            self.app.get(&format!("/api/v1{own}/download")).token("ada").send().await.unwrap();
        file.text().trim_start_matches('\u{feff}').to_owned()
    }
    /// Điền số đếm vào dòng của kho A trong file xuất rồi nhập.
    async fn import(&self, file: &str, real: i64) {
        let mut lines = file.lines();
        let head = lines.next().unwrap();
        let at = head.split(',').position(|name| name == "counted").unwrap();
        let mut csv = format!("{head}\n");
        for line in lines.filter(|line| line.starts_with("A,")) {
            let mut cells: Vec<String> = line.split(',').map(str::to_owned).collect();
            cells[at] = real.to_string();
            csv += &format!("{}\n", cells.join(","));
        }
        let uri = "/api/v1/kernel/imports?importer=inventory.stock_count&dry_run=false";
        let made = self.app.post(uri).token("ada").bytes(csv.into_bytes()).send().await.unwrap();
        assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.text());
        let own = format!("/kernel/imports/{}", id(&made.json()["data"]));
        drain(&self.app).await;
        let (_, errors) =
            call(&self.app, "ada", "GET", &format!("{own}/errors?limit=100"), "*", None).await;
        let codes: Vec<&str> = errors["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["code"].as_str().unwrap())
            .collect();
        let last = self.on_hand(&self.a).await;
        audit(&self.app).await;
        assert!(
            last == real || codes == ["inventory.corrected_since_counted"],
            "sổ {last}, hàng thật {real}, lỗi {codes:?}"
        );
    }
}

macro_rules! case {
    ($name:ident, |$w:ident| $body:block) => {
        #[tokio::test]
        async fn $name() {
            TestDatabase::run(async |test| {
                let $w = W::new(test).await;
                $body
            })
            .await
            .unwrap();
        }
    };
}

fn found(sent: &Value, quantity: i64) -> Value {
    json!({"returned": [{"line_id": sent["lines"][0]["id"], "quantity": quantity}]})
}

// Sổ nói gửi 10, thật ra 12 cái đi: A còn thật 8, sổ 10.
case!(thua_dem_giai_quyet_chot, |w| {
    let sent = w.send(10).await;
    w.receive(&sent, 12).await;
    let own = w.count(&w.a, 8).await;
    w.settle(&sent, json!({"deduct_extra": true})).await;
    w.close(&w.a, &own, 8).await;
});
// Gửi 10, thật ra 6 đi: 4 cái còn nằm ở A. Thật 14, sổ 10.
case!(thieu_dem_giai_quyet_chot, |w| {
    let sent = w.send(10).await;
    w.receive(&sent, 6).await;
    let own = w.count(&w.a, 14).await;
    w.settle(&sent, found(&sent, 4)).await;
    w.close(&w.a, &own, 14).await;
});
// Cùng phiếu, nhưng 4 cái theo xe về SAU lúc đếm: đếm 10, rồi về thành 14.
case!(thieu_hang_ve_sau_luc_dem, |w| {
    let sent = w.send(10).await;
    w.receive(&sent, 6).await;
    let own = w.count(&w.a, 10).await;
    w.settle(&sent, found(&sent, 4)).await;
    w.close(&w.a, &own, 14).await;
});
case!(thua_file, |w| {
    let sent = w.send(10).await;
    w.receive(&sent, 12).await;
    let file = w.export().await;
    w.settle(&sent, json!({"deduct_extra": true})).await;
    w.import(&file, 8).await;
});
case!(thieu_file, |w| {
    let sent = w.send(10).await;
    w.receive(&sent, 6).await;
    let file = w.export().await;
    w.settle(&sent, found(&sent, 4)).await;
    w.import(&file, 14).await;
});
case!(giai_quyet_truoc_dem_sau, |w| {
    let sent = w.send(10).await;
    w.receive(&sent, 12).await;
    w.settle(&sent, json!({"deduct_extra": true})).await;
    let own = w.count(&w.a, 8).await;
    w.close(&w.a, &own, 8).await;
});
case!(giai_quyet_truoc_thieu, |w| {
    let sent = w.send(10).await;
    w.receive(&sent, 6).await;
    w.settle(&sent, found(&sent, 4)).await;
    let own = w.count(&w.a, 14).await;
    w.close(&w.a, &own, 14).await;
});
// Đối chứng: cùng phần lệch, sửa bằng điều chỉnh tay.
case!(doi_chung_tay, |w| {
    let sent = w.send(10).await;
    w.receive(&sent, 12).await;
    let own = w.count(&w.a, 8).await;
    post(&w.app, adjustment(&w.a, &w.pan, -2)).await;
    w.settle(&sent, json!({"deduct_extra": false})).await;
    w.close(&w.a, &own, 8).await;
});
// Huỷ: xe quay về sau lúc đếm.
case!(huy_hang_ve_sau, |w| {
    let sent = w.send(10).await;
    let own = w.count(&w.a, 10).await;
    ok(&w.app, "ada", "POST", &format!("/transfers/{}/cancel", id(&sent)), None).await;
    w.close(&w.a, &own, 20).await;
});
// Huỷ: hàng chưa hề rời A (lập nhầm phiếu), người đếm thấy đủ 20.
case!(huy_hang_chua_di, |w| {
    let sent = w.send(10).await;
    let own = w.count(&w.a, 20).await;
    ok(&w.app, "ada", "POST", &format!("/transfers/{}/cancel", id(&sent)), None).await;
    w.close(&w.a, &own, 20).await;
});

/// Kho đi được đếm (hay sửa tay) SAU lúc gửi rồi mới huỷ, tìm thấy, trừ bù: lần sửa đó có thể đã gồm hàng của phiếu, nên hỏi lại. `false`: người gọi chưa nói gì.
async fn asked(w: &W, uri: &str, mut body: Value, left: i64) {
    let before = w.on_hand(&w.a).await;
    let refusal = (409, "inventory.corrected_since_sent");
    refused(&w.app, "ada", "POST", uri, Some(body.clone()), refusal).await;
    assert_eq!(w.on_hand(&w.a).await, before);
    body["despite_correction"] = json!(true);
    ok(&w.app, "ada", "POST", uri, Some(body)).await;
    assert_eq!(w.on_hand(&w.a).await, left);
    audit(&w.app).await;
}

case!(chot_roi_huy, |w| {
    // Lập phiếu mà xe chưa đi: đếm thấy đủ 20 (sổ 10).
    let sent = w.send(10).await;
    let own = w.count(&w.a, 20).await;
    w.close(&w.a, &own, 20).await;
    let cancel = format!("/transfers/{}/cancel", id(&sent));
    refused(&w.app, "ada", "POST", &cancel, None, (409, "inventory.corrected_since_sent")).await;
    // Không huỷ mà đóng phiếu với 0 cái tới nơi, không khai gì là tìm thấy: sổ vẫn đúng hàng thật.
    w.receive(&sent, 0).await;
    w.settle(&sent, json!({})).await;
    assert_eq!(w.on_hand(&w.a).await, 20);
    // Người ta chắc lần đếm không gồm hàng của phiếu thì vẫn huỷ được.
    let sent = w.send(5).await;
    post(&w.app, adjustment(&w.a, &w.pan, 1)).await;
    asked(&w, &format!("/transfers/{}/cancel", id(&sent)), json!({}), 21).await;
});
case!(chot_roi_tim_thay, |w| {
    let sent = w.send(10).await;
    w.receive(&sent, 6).await;
    let own = w.count(&w.a, 14).await;
    w.close(&w.a, &own, 14).await;
    asked(&w, &format!("/transfers/{}/settle", id(&sent)), found(&sent, 4), 18).await;
});
case!(chot_roi_tru_phan_thua, |w| {
    let sent = w.send(10).await;
    w.receive(&sent, 12).await;
    let own = w.count(&w.a, 8).await;
    w.close(&w.a, &own, 8).await;
    let settle = format!("/transfers/{}/settle", id(&sent));
    asked(&w, &settle, json!({"deduct_extra": true}), 6).await;
});
// Chỉ hỏi khi có người sửa số CÙNG chiều: phiếu chuyển khác, bán, nhập, hay sửa ngược chiều thì không thể đã gồm hàng này.
case!(khong_hoi_khi_khong_lien_quan, |w| {
    let (one, two, three) = (w.send(2).await, w.send(3).await, w.send(4).await);
    for sent in [&one, &two] {
        ok(&w.app, "ada", "POST", &format!("/transfers/{}/cancel", id(sent)), None).await;
    }
    post(&w.app, adjustment(&w.a, &w.pan, -1)).await;
    post(&w.app, receipt(&w.a, &w.pan, 7)).await;
    ok(&w.app, "ada", "POST", &format!("/transfers/{}/cancel", id(&three)), Some(json!({}))).await;
    assert_eq!(w.on_hand(&w.a).await, 26);
    audit(&w.app).await;
});
// Hàng hỏng bỏ khỏi kệ, đếm phần còn lại, rồi mới có người ghi phiếu xuất: số đếm đó không dùng được nữa.
case!(dem_roi_moi_ghi_hang_hong, |w| {
    let mut left = 20;
    for reason in ["damage", "expired", "other", "loss"] {
        left -= 2;
        let own = w.count(&w.a, left).await;
        let mut out = receipt(&w.a, &w.pan, 2);
        (out["kind"], out["reason"], out["note"]) = (json!("issue"), json!(reason), json!("x"));
        post(&w.app, out).await;
        let refusal = (409, "inventory.corrected_since_counted");
        refused(&w.app, "ada", "POST", &format!("{own}/post"), Some(json!({})), refusal).await;
        w.close(&w.a, &own, left).await;
    }
});
// Huỷ mà bỏ qua câu hỏi "lần sửa sổ kia đã gồm hàng này chưa", hay huỷ phần còn lại của phiếu nhận dở, là quyết định như giải quyết chênh lệch: cần `inventory.adjust`.
case!(huy_bo_qua_cau_hoi_can_quyen_dieu_chinh, |w| {
    let denied = (403, "permission_denied");
    let sure = || Some(json!({"despite_correction": true}));
    let cancel = |sent: &Value| format!("/transfers/{}/cancel", id(sent));
    let (whole, part, plain) = (w.send(5).await, w.send(4).await, w.send(3).await);
    let one = json!({"lines": [{"line_id": part["lines"][0]["id"], "received": 1}]});
    part_came(&w.app, "kim", &id(&part), one).await;
    // Chưa ai sửa sổ mà đã nói trước "không sao đâu" thì cũng vậy.
    refused(&w.app, "kim", "POST", &cancel(&whole), sure(), denied).await;
    ok(&w.app, "kim", "POST", &cancel(&plain), Some(json!({"despite_correction": false}))).await;
    post(&w.app, adjustment(&w.a, &w.pan, 1)).await;
    let asks = (409, "inventory.corrected_since_sent");
    refused(&w.app, "kim", "POST", &cancel(&whole), None, asks).await;
    refused(&w.app, "kim", "POST", &cancel(&whole), sure(), denied).await;
    refused(&w.app, "kim", "POST", &cancel(&part), None, denied).await;
    refused(&w.app, "kim", "POST", &cancel(&part), sure(), denied).await;
    assert_eq!(w.on_hand(&w.a).await, 12);
    ok(&w.app, "ada", "POST", &cancel(&whole), sure()).await;
    ok(&w.app, "ada", "POST", &cancel(&part), sure()).await;
    assert_eq!(w.on_hand(&w.a).await, 20);
    audit(&w.app).await;
});
// Phiếu nhập / xuất với lý do không có chứng từ nào đối chiếu được cũng là người ta sửa sổ theo hàng thật.
case!(phieu_ghi_tay_roi_huy_hay_tru, |w| {
    let by_hand = async |kind: &str, reason: &str| {
        let mut paper = receipt(&w.a, &w.pan, 2);
        (paper["kind"], paper["reason"], paper["note"]) = (json!(kind), json!(reason), json!("x"));
        post(&w.app, paper).await;
    };
    let sent = w.send(2).await;
    by_hand("receipt", "other").await;
    asked(&w, &format!("/transfers/{}/cancel", id(&sent)), json!({}), 22).await;
    let mut left = 22;
    for reason in ["other", "damage", "expired"] {
        let sent = w.send(1).await;
        w.receive(&sent, 2).await;
        by_hand("issue", reason).await;
        left -= 4;
        let settle = format!("/transfers/{}/settle", id(&sent));
        asked(&w, &settle, json!({"deduct_extra": true}), left).await;
    }
});
// Trừ phần thừa mà chỉ có người THÊM vào sổ (hay xuất hàng bình thường) sau lúc gửi: không thể đã gồm phần trừ này, nên không hỏi.
case!(sua_nguoc_chieu_roi_tru_phan_thua, |w| {
    let sent = w.send(10).await;
    w.receive(&sent, 12).await;
    post(&w.app, adjustment(&w.a, &w.pan, 3)).await;
    let mut out = receipt(&w.a, &w.pan, 1);
    (out["kind"], out["reason"]) = (json!("issue"), json!("sample"));
    post(&w.app, out).await;
    w.settle(&sent, json!({"deduct_extra": true})).await;
    assert_eq!(w.on_hand(&w.a).await, 10);
    audit(&w.app).await;
});
