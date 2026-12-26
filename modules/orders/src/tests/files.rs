//! Xuất CSV: đúng bộ lọc, đúng phạm vi, dòng cộng lại đúng tổng đơn, và chữ người mua gõ không thành công thức.

use super::*;

/// Đọc CSV của module: ô có dấu phẩy, ngoặc kép, xuống dòng thì nằm trong ngoặc kép.
fn table(raw: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut cell, mut quoted) = (Vec::new(), Vec::new(), String::new(), false);
    let mut chars = raw.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' => quoted = !quoted,
            ',' if !quoted => row.push(std::mem::take(&mut cell)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            c => cell.push(c),
        }
    }
    rows
}

async fn export(store: &Store, sheet: &str, query: &str) -> Vec<Vec<String>> {
    let uri = format!("/api/v1/orders/export/{sheet}?{query}");
    let file = store.get(&uri).token("boss").send().await.unwrap();
    assert!(file.status_code().is_success(), "{}", file.text());
    assert!(file.header("content-type").starts_with("text/csv"));
    assert!(file.header("cache-control").contains("no-store"));
    table(&file.text())
}

fn column<'a>(rows: &'a [Vec<String>], name: &str) -> Vec<&'a str> {
    let at = rows[0].iter().position(|one| one == name).unwrap();
    rows[1..].iter().map(|row| row[at].as_str()).collect()
}

#[tokio::test]
async fn xuat_don_va_dong() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (pan, cup) =
            (store.goods("CHAO", 108_000, 9).await, store.goods("COC", 54_000, 9).await);
        let note = "=HYPERLINK(\"http://x\"),\nxuống dòng";
        let (one, _) = store.guest_buys(&[(&pan, 2), (&cup, 1)], json!({"note": note})).await;
        let (two, _) = store.guest_buys(&[(&cup, 1)], json!({})).await;
        store.step(&two, "cancel").await;
        let rows = export(&store, "orders", "").await;
        assert_eq!(column(&rows, "number"), ["DH261220-0001", "DH261220-0002"]);
        assert_eq!(column(&rows, "total_minor"), ["300000", "84000"]);
        assert_eq!(column(&rows, "buyer_phone")[0].trim_start_matches('\''), "+84912345678");
        let cell = column(&rows, "note")[0];
        assert!(!cell.starts_with('=') && cell.ends_with("xuống dòng"), "{cell}");
        assert_eq!(column(&export(&store, "orders", "status=pending").await, "number").len(), 1);
        let lines = export(&store, "lines", "status=pending").await;
        assert_eq!(column(&lines, "kind"), ["physical", "physical", "shipping"]);
        let sum: i64 =
            column(&lines, "total_minor").iter().map(|one| one.parse::<i64>().unwrap()).sum();
        assert_eq!(sum, minor(&one["amounts"], "total_minor"));
        let all: String = lines.concat().concat();
        assert!(
            !all.contains("Example") && !all.contains("example.com"),
            "dòng đơn không có dữ liệu cá nhân"
        );
    })
    .await
    .unwrap();
}
