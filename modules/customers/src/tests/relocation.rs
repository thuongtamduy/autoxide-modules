//! Tách một nhánh thành khách riêng và gộp hai khách THẬT: mọi thứ của một khách hàng đi cùng nhau, nhóm và nhãn của nút trên được chép; gộp hai bên có chung
//! người mua thì không bị chặn, hồ sơ sang sau thành nghi trùng.

use autoxide_kernel::access::Principal;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_testkit::relocation_violations;

use super::*;
use crate::duplicates::check;
use crate::entity::{Address, Customer, Group, Label, Merged, Note};

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(1), ALL.map(str::to_owned))
}

async fn count<R: Record>(tenant: &TenantContext) -> i64
where
    R::Scope: AcceptedBy<InTenant>,
{
    tenant.db().read_latest().find::<R>().count().await.unwrap()
}

#[tokio::test]
async fn khai_du_moi_bang() {
    TestDatabase::run(async |test| {
        let app = builder(test).tenant("acme").placement("spare").build().await.unwrap();
        assert_eq!(relocation_violations(&app).await.unwrap(), Vec::<String>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tach_roi_gop_lai() {
    TestDatabase::run(async |test| {
        let app = builder(test)
            .user("ops", 9, &["kernel.tenants.read", "kernel.tenants.manage"])
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "boss", boss())
            .publish_users()
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let north = OrgId::from_uuid(Uuid::now_v7());
        let write = autoxide_testkit::all_tenants(acme.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, acme.id()).await.unwrap();
        OrgTree::insert(&write, acme.id(), north, root, 8).await.unwrap();
        write.commit().await.unwrap();

        let at = |name: &str, email: &str, org: OrgId| json!({"name": name, "email": email, "org_id": org.as_uuid()});
        let ada = customer(&app, "boss", at("Ada", "ada@example.com", north)).await;
        let old = customer(&app, "boss", at("Ada cũ", "", north)).await;
        let bob = customer(&app, "boss", at("Bob", "bob@example.com", root)).await;
        for id in [&ada, &bob] {
            ok(&app, "POST", &format!("/{id}/addresses"), "boss", Some(address("1"))).await;
            ok(&app, "POST", &format!("/{id}/notes"), "boss", Some(json!({"body": "x"}))).await;
        }
        let merge = json!({"source_id": old, "source_version": "*"});
        let merge = app.post(&format!("{API}/{ada}/merge")).token("boss").header("if-match", "*").json(merge);
        assert_eq!(merge.send().await.unwrap().status_code(), StatusCode::OK);
        for kind in ["groups", "labels"] {
            let body = json!({"name": "Chung", "org_id": root.as_uuid()});
            let id = text(&ok(&app, "POST", &format!("/{kind}"), "boss", Some(body)).await["id"]);
            ok(&app, "POST", &format!("/{kind}/{id}/members"), "boss", Some(json!({"add": [ada, bob]}))).await;
        }

        let moved = app.split_tenant("acme", north, "acme-north", "spare").await.unwrap();
        for tenant in [&acme, &moved] {
            assert_eq!(count::<Customer>(tenant).await, 1);
            assert_eq!(count::<Address>(tenant).await, 1);
            assert_eq!(count::<Note>(tenant).await, 1);
            assert_eq!(count::<Group>(tenant).await, 1);
            assert_eq!(count::<Label>(tenant).await, 1);
        }
        assert_eq!((count::<Merged>(&acme).await, count::<Merged>(&moved).await), (0, 1));
        app.users().set("north", boss().in_tenant(moved.id()));
        let seen = ok(&app, "GET", &format!("/{ada}"), "north", None).await;
        assert_eq!(seen["name"], "Ada");
        assert_eq!(seen["label_ids"].as_array().unwrap().len(), 1);
        assert!(seen["group_id"].is_string());
        ok(&app, "GET", &format!("/groups/{}", text(&seen["group_id"])), "north", None).await;
        assert_eq!(refused(&app, "GET", &format!("/{bob}"), "north", None).await.0, 404);
        assert_eq!(refused(&app, "GET", &format!("/{ada}"), "boss", None).await.0, 404);
        // Chống trùng đi theo: bên mới vẫn từ chối email của Ada, bên cũ thì nhận.
        assert_eq!(refused(&app, "POST", "", "north", Some(json!({"name": "X", "email": "ada@example.com"}))).await.0, 409);
        let twin = customer(&app, "boss", at("Ada ở bên cũ", "ada@example.com", root)).await;

        let people = crate::people::People { outbox: None, secrets: None };
        modules_common::people_check::parted(&people, (&acme, &moved), Uuid::from_u128(1)).await.unwrap();

        let acme = app.merge_tenant("acme-north", "acme", root).await.unwrap();
        assert_eq!(count::<Customer>(&acme).await, 3);
        assert_eq!((count::<Group>(&acme).await, count::<Label>(&acme).await), (1, 1));
        check(&acme).await.unwrap();
        let doubtful = ok(&app, "GET", "?duplicates=true", "boss", None).await;
        assert_eq!(names(&doubtful), ["Ada"], "the receiving tenant's customer keeps the address");
        let same = ok(&app, "GET", &format!("/{ada}/duplicates"), "boss", None).await;
        assert_eq!(same[0]["id"], json!(twin));
        modules_common::people_check::joined(&people, &acme, Uuid::from_u128(1)).await.unwrap();
    })
    .await
    .unwrap();
}
