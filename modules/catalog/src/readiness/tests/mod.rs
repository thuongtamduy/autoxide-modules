//! Test của lượt kiểm đầu ngày, trên cả SQLite và PostgreSQL, với gói luật BẬT. Lô và số lô nhỏ khi test (`job.rs`), nên phần nối tiếp
//! luôn được chạy.

mod daily;
mod figures;
mod leaving;
mod notices;
mod paths;
mod relocation;

use autoxide_kernel::job::JobQueue;
use serde_json::Value;

use crate::rules::tests::World;
use crate::tests::ok;

/// Việc mà lịch của core xếp lúc đầu ngày cho mỗi khách, rồi mọi job tới giờ. Gọi thẳng, vì khách vừa tạo trong ngày thì lịch bắt đầu từ ngày
/// sau; lịch thật: `daily::job_chay_dung_dau_ngay`.
pub(crate) async fn start_of_day(world: &World) {
    let app = &world.app;
    let mut tenants = vec![app.default_tenant()];
    for slug in ["acme", "acme-a"] {
        // Khách chưa có, hay đã gộp đi: bỏ qua.
        tenants.extend(app.tenant(slug).await.ok());
    }
    for tenant in tenants {
        super::job::plan(&JobQueue::new("catalog"), &tenant).await.unwrap();
    }
    world.work().await;
}

/// Hàng sắp bị ngừng và đã bị ngừng, cũ trước.
pub(super) async fn issues(world: &World) -> Value {
    ok(&world.app, "GET", "/sale-issues?order=asc", None).await
}
