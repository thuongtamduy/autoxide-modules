//! Việc nền: báo sắp hết hạn khi việc hằng ngày chạy lại, và file mã, lần sinh mã, thêm, bỏ, dừng cùng lúc.
use autoxide_kernel::job::{EnqueueOptions, Job, JobQueue};
use serde::{Deserialize, Serialize};

use super::*;

#[cfg(test)]
mod kit {
    pub(super) use autoxide_kernel::unstable::storage::Storage;
}

#[derive(Debug, Serialize, Deserialize)]
struct Day {}

impl Job for Day {
    const KIND: &'static str = crate::jobs::START_DAY;
}

/// Việc hằng ngày chạy hai lần trong một ngày (một bước khác hỏng nên core chạy lại): chương trình vừa được chạy tiếp ở giữa cũng phải được báo.
#[tokio::test]
async fn ending_soon_twice_a_day() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let tenant = store.default_tenant();
        store.runs(json!({"title": "One"})).await;
        let two = store.runs(json!({"title": "Two"})).await;
        let uri = |what: &str| format!("/promotions/programs/{two}/{what}");
        ok(&store, "boss", "POST", &uri("pause"), Some(json!({"reason": "mistake"}))).await;
        store.clock().set(at("2026-08-29T03:00:00Z"));
        let day = async || {
            let write = tenant.db().begin_write().await.unwrap();
            JobQueue::new("promotions")
                .enqueue(&write, &tenant, &Day {}, EnqueueOptions::default())
                .await
                .unwrap();
            write.commit().await.unwrap();
            drain(&store).await;
            let read = tenant.db().read_latest();
            let told = read
                .find::<Program>()
                .filter(Program::ID.eq(uuid(&two)))
                .one()
                .await
                .unwrap()
                .unwrap()
                .told;
            let sent = store.api::<FakeNotifier>().unwrap().sent();
            (told, sent.iter().filter(|one| one.kind == "promotions.programs_ending").count())
        };
        let first = day().await;
        ok(&store, "boss", "POST", &uri("activate"), None).await;
        let second = day().await;
        store.clock().advance(Duration::from_days(1));
        let third = day().await;
        eprintln!("{first:?} {second:?} {third:?}");
        assert_eq!((first, third.1), ((0, 1), 2), "marked as told: {}", third.0);
    })
    .await
    .unwrap();
}

/// File mã, lần sinh mã, mã lẻ, bỏ mã, dừng chương trình, cùng lúc: mỗi lần sinh nói đúng số mã nó tạo, không mã nào hai lần, dừng rồi thì thôi.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_and_batches() {
    TestDatabase::run(async |test| {
        let app = people(builder(test))
            .publish_users()
            .provide::<dyn kit::Storage>(Arc::new(autoxide_testkit::MemoryStorage::new()))
            .build()
            .await
            .unwrap();
        let store = Arc::new(stock_up(app).await);
        for round in 0..2 {
            let program = store.runs(json!({"trigger": "code"})).await;
            let other = store.runs(json!({"trigger": "code"})).await;
            for n in 0..3 {
                let body = json!({"program_id": if n == 1 { &other } else { &program }, "key": format!("k{n}"), "quantity": 1200});
                ok(&store, "boss", "POST", "/promotions/code-batches", Some(body)).await;
            }
            for file in 0..2 {
                let mut csv = "program_id,code,max_uses\n".to_owned();
                for n in 0..300 {
                    // Both files share half of their codes, and mix the two promotions in opposite orders.
                    let own = if (n + file) % 2 == 0 { &program } else { &other };
                    csv.push_str(&format!("{own},FILE{round}X{}X{},1\n", if n < 150 { 9 } else { file }, n));
                }
                let made = store.post("/api/v1/kernel/imports?importer=promotions.codes&dry_run=false").token("boss").bytes(csv.into_bytes()).send().await.unwrap();
                assert_eq!(made.status_code(), StatusCode::CREATED);
            }
            let mut tasks = Vec::new();
            for worker in 0..4 {
                let (store, clock, program) = (store.clone(), store.clock().clone(), program.clone());
                tasks.push(tokio::spawn(async move {
                    clock
                        .run(async {
                            for turn in 0..12 {
                                if worker < 3 {
                                    store.run_jobs().await.unwrap();
                                } else if turn < 6 {
                                    let body = json!({"program_id": program, "code": format!("HAND{round}X{turn}"), "terms": {}});
                                    let (status, made) = call(&store, "boss", "POST", "/promotions/codes", Some(body)).await;
                                    assert!(status.is_success(), "{made}");
                                    if turn % 2 == 0 {
                                        ok(&store, "boss", "DELETE", &format!("/promotions/codes/{}", id(&made["data"])), None).await;
                                    }
                                } else if turn == 6 && round == 1 {
                                    ok(&store, "boss", "POST", &format!("/promotions/programs/{program}/end"), Some(json!({"reason": "mistake"}))).await;
                                }
                            }
                        })
                        .await;
                }));
            }
            for task in tasks {
                task.await.unwrap();
            }
            drain(&store).await;
            let tenant = store.default_tenant();
            let read = tenant.db().read_latest();
            for batch in read.find::<crate::entity::Batch>().all().await.unwrap() {
                let real = read.find::<Code>().filter(Code::BATCH_ID.eq(Some(batch.id))).count().await.unwrap();
                assert_eq!((batch.made, batch.status.as_str()), (real, "done"), "{batch:?}");
                assert!(round == 1 || batch.made == batch.wanted);
            }
            let shared = read.find::<Code>().filter(Code::BATCH_ID.is_null()).all().await.unwrap();
            let mine = shared.iter().filter(|one| one.code.starts_with(&format!("FILE{round}"))).count();
            eprintln!("round {round}: {mine} from files");
            assert!(round == 1 || mine == 450, "{mine}");
        }
        audit_tenant(&store.default_tenant()).await;
    })
    .await
    .unwrap();
}
