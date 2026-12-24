//! Module bị tắt rồi bật lại: event trong lúc đó không được giao, core xếp job đối chiếu (`reconcile.rs`) và bình luận theo kịp bài.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use serde_json::json;
use uuid::Uuid;

use super::comments::{ALL, BOSS, LAN, ok, published, ready, turn_on, write};
use super::*;
use crate::comments::entity::Thread;

async fn settle(app: &TestApp) {
    loop {
        let events = app.deliver_events().await.unwrap();
        if events + app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
}

/// Cả ba lần dựng app có cùng người dùng.
fn people(builder: TestAppBuilder<'_>) -> TestAppBuilder<'_> {
    builder.user("boss", BOSS, &ALL).user("lan", LAN, &[])
}

/// Năm bài (lô của job khi test là 2): ba bài bị xoá, một bài chuyển nút, một bài để yên.
#[tokio::test]
async fn bat_lai_thi_theo_kip_bai_da_xoa_va_da_chuyen_nut() {
    TestDatabase::run(async |test| {
        let on = people(builder(test)).build().await.unwrap();
        turn_on(&on, "boss").await;
        ready(&on, &on.default_tenant(), "lan", LAN, "Lan").await;
        let mut entries = Vec::new();
        for n in 0..5 {
            let entry = published(&on, "boss", &format!("bai-{n}"), None).await;
            write(&on, "lan", &entry, "Chào").await;
            entries.push(entry);
        }
        settle(&on).await;
        drop(on);

        let off = provided(test, Arc::new(FakeMailer::new()))
            .module(super::base::Stub("auth"))
            .module(super::base::Stub("mail"))
            .module(content::module());
        let off = people(off.module_turned_off(crate::module())).build().await.unwrap();
        let tenant = off.default_tenant();
        let north = OrgId::from_uuid(Uuid::now_v7());
        let write = autoxide_testkit::all_tenants(off.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        OrgTree::insert(&write, tenant.id(), north, root, 8).await.unwrap();
        write.commit().await.unwrap();
        for gone in [&entries[0], &entries[2], &entries[4]] {
            ok(&off, "DELETE", &format!("/content/entries/{gone}"), "boss", None).await;
        }
        let there = Some(json!({"org_id": north.as_uuid()}));
        ok(&off, "POST", &format!("/content/entries/{}/transfer", entries[1]), "boss", there).await;
        settle(&off).await;
        let threads: Vec<Thread> = tenant.db().read_latest().find::<Thread>().all().await.unwrap();
        assert!(threads.iter().all(|thread| !thread.entry_deleted), "module đang tắt");
        drop(off);

        let on = people(builder(test)).build().await.unwrap();
        settle(&on).await;
        let read = on.default_tenant();
        let threads: Vec<Thread> = read.db().read_latest().find::<Thread>().all().await.unwrap();
        let of = |at: usize| {
            let entry: Uuid = entries[at].parse().unwrap();
            let thread = threads.iter().find(|thread| thread.entry_id == entry).unwrap();
            (thread.entry_deleted, thread.org_id)
        };
        for at in [0, 2, 4] {
            assert!(of(at).0, "bài {at} đã xoá");
        }
        assert_eq!(of(1), (false, north.as_uuid()));
        assert_eq!(of(3), (false, root.as_uuid()));
    })
    .await
    .unwrap();
}
