//! Test của lượt kiểm đầu ngày, trên cả SQLite và PostgreSQL, với gói luật BẬT. Lô và số lô nhỏ khi test (`job.rs`), nên phần nối tiếp
//! luôn được chạy.

mod daily;
mod leaving;
mod notices;
mod paths;
mod relocation;

use autoxide_kernel::job::{JobContext, JobHandler as _};
use autoxide_kernel::module::Module as _;
use serde_json::Value;

use super::job::SWEEP_KIND;
use crate::rules::tests::World;
use crate::tests::ok;

/// Chạy lượt quét mà lịch xếp mỗi giờ, rồi mọi job tới giờ.
pub(crate) async fn start_of_day(world: &World) {
    let app = &world.app;
    // Như lịch thật: một lượt trên mỗi database.
    for (.., database) in app.registry().databases().await.unwrap() {
        let job = JobContext::for_database(database, SWEEP_KIND, Value::Null, 1)
            .declared_by(&crate::module().manifest());
        let jobs = autoxide_kernel::job::JobQueue::new("catalog");
        let tenants = app.tenant_directory(&crate::module().manifest());
        super::job::sweep_handler(jobs, tenants).run(&job).await.unwrap();
    }
    world.work().await;
}

/// Hàng sắp bị ngừng và đã bị ngừng, cũ trước.
pub(super) async fn issues(world: &World) -> Value {
    ok(&world.app, "GET", "/sale-issues?order=asc", None).await
}
