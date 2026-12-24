//! Test bộ giới hạn số lần gửi: trần, tách theo việc / người / khách, gửi đồng thời.

use std::net::IpAddr;

use autoxide_kernel::time::Duration;

use super::*;
use crate::limits::{by_network, hit, too_many};

const HOUR: Duration = Duration::from_hours(1);

fn from(action: &str, address: &str) -> String {
    by_network(action, Some(address.parse::<IpAddr>().unwrap()))
}

#[tokio::test]
async fn du_tran_thi_chan_mot_gio() {
    TestDatabase::run(async |test| {
        let app = builder(test).tenant("a").tenant("b").build().await.unwrap();
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        app.clock().set(app.clock().now());
        let me = &from("forms.submit", "192.0.2.7");
        for _ in 0..3 {
            assert!(hit(&a, me, 3, HOUR).await.unwrap().is_none());
        }
        // Số giây chờ có trong `Retry-After` của 429.
        let wait = hit(&a, me, 3, HOUR).await.unwrap().unwrap();
        assert!((1..=3600).contains(&wait), "{wait}");
        assert_eq!(too_many(wait).retry_after(), Some(wait));
        // Người khác, việc khác, khách khác đếm riêng.
        for (tenant, other) in [
            (&a, &from("forms.submit", "192.0.2.8")),
            (&a, &from("comments.report", "192.0.2.7")),
            (&b, me),
        ] {
            assert!(hit(tenant, other, 3, HOUR).await.unwrap().is_none(), "{other}");
        }
        app.clock().advance(HOUR);
        assert!(hit(&a, me, 3, HOUR).await.unwrap().is_none());
        // IPv6 đếm theo khối /64; không biết địa chỉ thì chung một khoá.
        assert_eq!(from("x", "2001:db8:1:2::1"), from("x", "2001:db8:1:2:ffff::9"));
        assert_ne!(from("x", "2001:db8:1:2::1"), from("x", "2001:db8:1:3::1"));
        assert_eq!(by_network("x", None), by_network("x", None));
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gui_dong_thoi_khong_lot_qua_tran() {
    TestDatabase::run(async |test| {
        let app = builder(test).build().await.unwrap();
        app.clock().set(app.clock().now());
        let clock = app.clock().clone();
        let tasks: Vec<_> = (0..12)
            .map(|_| {
                let (tenant, clock) = (app.default_tenant(), clock.clone());
                // Việc test tự `spawn` không thấy đồng hồ của test: chạy trong `clock.run` để cùng một khung giờ.
                tokio::spawn(async move {
                    let me = from("forms.submit", "192.0.2.7");
                    clock.run(hit(&tenant, &me, 5, HOUR)).await.unwrap()
                })
            })
            .collect();
        let mut allowed = 0;
        for task in tasks {
            allowed += u32::from(task.await.unwrap().is_none());
        }
        assert_eq!(allowed, 5);
    })
    .await
    .unwrap();
}
