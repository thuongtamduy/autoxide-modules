//! 451 của mục đang bị ẩn khi khách có nhiều website, mỗi website một bộ tiền tố và một lịch sử tiền tố (`restrictions_view.rs`): không thay đổi nào
//! để thứ khác hiện ra ở đó, và không từ chối thay đổi vô hại. Chạy trên SQLite và PostgreSQL.

use std::collections::BTreeMap;
use std::sync::Mutex;

use autoxide_kernel::tenancy::OrgId;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::org_tests::{call, publish};
use crate::relocation_tests::{World, draft, term};
use crate::restrictions_public_tests::{complaint, lift, restrict};
use crate::support_tests::SqlQueries as _;

const USED: &str = "content.restricted_address_used";

/// Đặt cài đặt; `Err`: câu trả lời khi bị từ chối.
async fn set(world: &World, name: &str, value: &str) -> Result<(), String> {
    let put = world.app.put(&format!("/api/v1/kernel/settings/{name}")).token("boss");
    let answer = put.json(json!({"value": value})).send().await.unwrap();
    let ok = answer.status_code().is_success();
    world.settle().await;
    if ok { Ok(()) } else { Err(answer.text()) }
}

async fn at(world: &World, site: &str, path: &str) -> (u16, Value) {
    let site = if site.is_empty() { String::new() } else { format!("&site={site}") };
    let (status, body) = world.resolve("boss", &format!("{path}{site}")).await;
    (status.as_u16(), body)
}

/// Chuyên mục `slug` ở nút `org`, có một bài đang đăng.
async fn live_category(world: &World, org: OrgId, slug: &str) {
    let category = term(&world.app, "boss", org.as_uuid(), "category", slug, None).await;
    world.post("boss", org, &format!("nuoi-{slug}"), &[&category], &[]).await;
}

/// Website "bac" cho chuyên mục nhận tiền tố của bài viết, trong khi cả khách vẫn dùng tiền tố đó cho bài.
#[tokio::test]
async fn website_rieng_nhan_tien_to_cua_bai_bi_an() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let post = world.post("boss", world.root, "q", &[], &[]).await;
        live_category(&world, world.root, "q").await;
        let north = world.north.as_uuid();
        set(&world, "content.sites", &json!({"bac": {"org_id": north}}).to_string()).await.unwrap();
        restrict(&world.app, "boss", &post).await;
        assert_eq!(at(&world, "bac", "/bai-viet/q").await.0, 451);
        let other = json!({"org_id": north, "post_prefix": "/tin", "category_prefix": "/bai-viet"});
        // Cả khi đổi website đang có lẫn khi khai một website mới cho nút đó.
        for sites in [json!({"bac": other}), json!({"bac": {"org_id": north}, "moi": other})] {
            let refused = set(&world, "content.sites", &sites.to_string()).await.unwrap_err();
            assert!(refused.contains(USED), "{refused}");
        }
        assert_eq!(at(&world, "bac", "/bai-viet/q").await.0, 451);
    })
    .await
    .unwrap();
}

/// Tiền tố của cả khách đổi mà một website giữ tiền tố riêng: tiền tố mới của khách vào sổ, và ở website đó là một tiền tố "từng dùng" mới hơn.
#[tokio::test]
async fn tien_to_moi_cua_khach_khong_doi_451_o_website_rieng() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let post = world.post("boss", world.root, "q", &[], &[]).await;
        live_category(&world, world.root, "q").await;
        let own = json!({"org_id": world.north.as_uuid(), "post_prefix": "/tin", "category_prefix": "/muc"});
        set(&world, "content.sites", &json!({"bac": own}).to_string()).await.unwrap();
        restrict(&world.app, "boss", &post).await;
        assert_eq!(at(&world, "bac", "/bai-viet/q").await.0, 451);
        for (name, value) in [("post", "/blog"), ("category", "/bai-viet")] {
            let _ = set(&world, &format!("content.{name}_prefix"), value).await;
            for site in ["", "bac"] {
                assert_eq!(at(&world, site, "/bai-viet/q").await.0, 451, "{name} {value}, {site}");
            }
        }
    })
    .await
    .unwrap();
}

/// Tiền tố từng dùng của chuyên mục mới hơn tiền tố từng dùng của bài: bài rời tiền tố thì địa chỉ dẫn tới chuyên mục.
#[tokio::test]
async fn tien_to_tung_dung_cua_chuyen_muc_moi_hon() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let post = world.post("boss", world.root, "q", &[], &[]).await;
        live_category(&world, world.root, "q").await;
        for (name, value) in [
            ("post", "/tin"),
            ("category", "/bai-viet"),
            ("category", "/chuyen-muc"),
            ("post", "/bai-viet"),
        ] {
            set(&world, &format!("content.{name}_prefix"), value).await.unwrap();
        }
        restrict(&world.app, "boss", &post).await;
        assert_eq!(at(&world, "", "/bai-viet/q").await.0, 451);
        let refused = set(&world, "content.post_prefix", "/tin").await.unwrap_err();
        assert!(refused.contains(USED), "{refused}");
        assert_eq!(at(&world, "", "/bai-viet/q").await.0, 451);
    })
    .await
    .unwrap();
}

/// Chuyên mục mới, sau khi bài đã bị ẩn, có địa chỉ cũ dưới tiền tố chuyên mục từng dùng trùng địa chỉ cũ của bài.
#[tokio::test]
async fn chuyen_muc_moi_khong_vao_tien_to_tung_dung() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let post = world.post("boss", world.root, "q", &[], &[]).await;
        for (name, value) in [("post", "/tin"), ("category", "/bai-viet"), ("category", "/chuyen-muc")] {
            set(&world, &format!("content.{name}_prefix"), value).await.unwrap();
        }
        restrict(&world.app, "boss", &post).await;
        assert_eq!(at(&world, "", "/bai-viet/q").await.0, 451);
        let new = |slug: &str| json!({"kind": "category", "translations": [{"locale": "vi", "name": "Q", "slug": slug}]});
        let (status, body) = call(&world.app, "POST", "/terms", "boss", Some(new("q"))).await;
        assert_eq!((status, &body["code"]), (StatusCode::CONFLICT, &json!(USED)), "{body}");
        // Slug khác thì được; đổi về slug đó thì không.
        let (status, made) = call(&world.app, "POST", "/terms", "boss", Some(new("r"))).await;
        assert!(status.is_success(), "{made}");
        let uri = format!("/terms/{}", made["data"]["id"].as_str().unwrap());
        let change = json!({"translations": [{"locale": "vi", "name": "Q", "slug": "q"}]});
        let (status, body) = call(&world.app, "PATCH", &uri, "boss", Some(change)).await;
        assert_eq!((status, &body["code"]), (StatusCode::CONFLICT, &json!(USED)), "{body}");
        assert_eq!(at(&world, "", "/bai-viet/q").await.0, 451);
    })
    .await
    .unwrap();
}

/// Trang gỡ rồi (`/x` là 410 tự động, nhường bài viết bị ẩn ở cùng địa chỉ), nay đăng lại ở `/y`: `/x` không được thành 301.
#[tokio::test]
async fn trang_dang_lai_khong_lay_lai_dia_chi_cu() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        set(&world, "content.post_prefix", "/").await.unwrap();
        let page = draft(&world.app, "boss", world.root.as_uuid(), "page", "x").await;
        publish(&world.app, "boss", &page).await;
        let go = async |action: &str| {
            call(&world.app, "POST", &format!("/entries/{page}/{action}"), "boss", None).await
        };
        assert_eq!(go("unpublish").await.0, StatusCode::OK);
        let post = world.post("boss", world.root, "x", &[], &[]).await;
        restrict(&world.app, "boss", &post).await;
        let gone =
            call(&world.app, "POST", &format!("/entries/{post}/unpublish"), "boss", None).await;
        assert_eq!(gone.0, StatusCode::OK, "{}", gone.1);
        assert_eq!(at(&world, "", "/x").await.0, 451);
        let change = Some(json!({"slug": "y"}));
        call(&world.app, "PATCH", &format!("/entries/{page}"), "boss", change).await;
        let (status, body) = go("publish").await;
        assert_eq!((status, &body["code"]), (StatusCode::CONFLICT, &json!(USED)), "{body}");
        assert_eq!(at(&world, "", "/x").await.0, 451);
    })
    .await
    .unwrap();
}

/// Bài bị ẩn chỉ ở website Bắc, chuyên mục cùng địa chỉ chỉ ở website Nam: không website nào thấy cả hai, nên gỡ bài được.
#[tokio::test]
async fn website_khac_khong_can_viec_go() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let sites = json!({
            "bac": {"org_id": world.north.as_uuid(), "post_prefix": "/tin", "category_prefix": "/muc"},
            "nam": {"org_id": world.south.as_uuid(), "post_prefix": "/bai", "category_prefix": "/tin"}});
        set(&world, "content.sites", &sites.to_string()).await.unwrap();
        let post = world.post("boss", world.north, "q", &[], &[]).await;
        live_category(&world, world.south, "q").await;
        restrict(&world.app, "boss", &post).await;
        assert_eq!((at(&world, "bac", "/tin/q").await.0, at(&world, "nam", "/tin/q").await.0), (451, 200));
        let (status, body) =
            call(&world.app, "POST", &format!("/entries/{post}/unpublish"), "boss", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!((at(&world, "bac", "/tin/q").await.0, at(&world, "nam", "/tin/q").await.0), (451, 200));
    })
    .await
    .unwrap();
}

/// Trang, bài, chuyên mục cùng slug mà không cùng địa chỉ: đổi tiền tố, website, ngôn ngữ, gỡ, lưu trữ đều được và vẫn 451.
#[tokio::test]
async fn viec_vo_hai_khong_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let post = world.post("boss", world.root, "q", &[], &[]).await;
        let page = draft(&world.app, "boss", world.root.as_uuid(), "page", "q").await;
        publish(&world.app, "boss", &page).await;
        live_category(&world, world.root, "q").await;
        restrict(&world.app, "boss", &post).await;
        let (north, south) = (world.north.as_uuid(), world.south.as_uuid());
        let one = json!({"bac": {"org_id": north, "post_prefix": "/bac"}});
        let two = json!({"bac": {"org_id": north, "post_prefix": "/"}, "nam": {"org_id": south, "category_prefix": "/c"}});
        let three = json!({"nam": {"org_id": south}});
        for (name, value) in [
            ("content.locales", "vi,en".to_owned()),
            ("content.post_prefix", "/".to_owned()),
            ("content.post_prefix", "/tin".to_owned()),
            ("content.category_prefix", "/muc".to_owned()),
            ("content.tag_prefix", "/nhan".to_owned()),
            ("content.sites", one.to_string()),
            ("content.sites", two.to_string()),
            ("content.sites", three.to_string()),
            ("content.post_prefix", "/bai-viet".to_owned()),
        ] {
            let done = set(&world, name, &value).await;
            assert!(done.is_ok(), "{name} = {value}: {done:?}");
            assert_eq!(at(&world, "", "/bai-viet/q").await.0, 451, "{name} = {value}");
        }
        for action in ["unpublish", "archive"] {
            let (status, body) =
                call(&world.app, "POST", &format!("/entries/{post}/{action}"), "boss", None).await;
            assert_eq!(status, StatusCode::OK, "{action}: {body}");
            assert_eq!(at(&world, "", "/bai-viet/q").await.0, 451, "{action}");
        }
    })
    .await
    .unwrap();
}

/// Số ngẫu nhiên có hạt giống: mỗi lần chạy đi đúng một đường.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % n as u64).unwrap()
    }

    fn pick<'a, T>(&mut self, all: &'a [T]) -> &'a T {
        &all[self.below(all.len())]
    }

    /// Quy ước ngẫu nhiên của website ở nút `org`.
    fn site(&mut self, org: Uuid) -> Value {
        let mut one = json!({"org_id": org});
        for name in ["post_prefix", "category_prefix", "tag_prefix"] {
            let prefix = *self.pick(&PREFIXES);
            if self.below(3) > 0 && (prefix != "/" || name == "post_prefix") {
                one[name] = json!(prefix);
            }
        }
        one
    }
}

const PREFIXES: [&str; 4] = ["/", "/a", "/b", "/c"];
const SLUGS: [&str; 2] = ["x", "y"];
const SITES: [&str; 3] = ["", "bac", "nam"];

type Seen = BTreeMap<(&'static str, String), (u16, String)>;

async fn everything(world: &World) -> Seen {
    let mut seen = Seen::new();
    for site in SITES {
        for prefix in PREFIXES {
            for slug in SLUGS {
                let path = format!("{}/{slug}", prefix.trim_end_matches('/'));
                let (status, body) = at(world, site, &path).await;
                seen.insert((site, path), (status, body.to_string()));
            }
        }
    }
    seen
}

/// Các địa chỉ đang 451 mà nay trả thứ khác.
fn uncovered(before: &Seen, after: &Seen) -> Vec<String> {
    let was = before.iter().filter(|(_, was)| was.0 == 451);
    let now = was.map(|(key, _)| (key, &after[key]));
    now.filter(|(_, now)| now.0 != 451).map(|(key, now)| format!("{key:?}: {now:?}")).collect()
}

/// Ghi thẳng cài đặt, không qua lượt kiểm, để biết điều gì xảy ra nếu nó không bị từ chối.
async fn force(world: &World, name: &str, value: Option<&str>) {
    let acme = world.tenant("acme").await;
    let write = autoxide_testkit::all_tenants(acme.database()).begin_write().await.unwrap();
    write
        .sql("DELETE FROM kernel_tenant_settings WHERE tenant_id = :owner AND name = :name")
        .bind("owner", acme.id().as_uuid())
        .bind("name", name.to_owned())
        .execute()
        .await
        .unwrap();
    if let Some(value) = value {
        let insert = "INSERT INTO kernel_tenant_settings (tenant_id, name, value, secret, updated_at) \
                      VALUES (:owner, :name, :value, :secret, :now)";
        write
            .sql(insert)
            .bind("owner", acme.id().as_uuid())
            .bind("name", name.to_owned())
            .bind("value", value.to_owned())
            .bind("secret", false)
            .bind("now", Timestamp::now())
            .execute()
            .await
            .unwrap();
    }
    write.commit().await.unwrap();
    // Một lần lưu bất kỳ làm mới bộ nhớ đệm cài đặt của core.
    set(world, "content.feed_size", "20").await.unwrap();
}

/// Trang, bài, chuyên mục, thẻ trùng slug ở ba website, làm việc ngẫu nhiên: địa chỉ đang 451 thì vẫn 451 sau mỗi việc thành công, và việc đổi cài
/// đặt bị từ chối thì đúng là sẽ để thứ khác hiện ra. Đây là phép so `restrictions_view.rs` với `public_resolve.rs`.
///
/// Trả số lần gặp 451 và số lần cài đặt bị từ chối.
async fn random_walk(seed: u64, steps: usize) -> (usize, usize) {
    let tried = Mutex::new((0, 0));
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let mut rng = Rng(seed * 0x9E37_79B9 + 1);
        let (north, south) = (world.north.as_uuid(), world.south.as_uuid());
        let mut settings: BTreeMap<String, String> = BTreeMap::new();
        for (name, value) in [("post", "/a"), ("category", "/b"), ("tag", "/c")] {
            settings.insert(format!("content.{name}_prefix"), value.to_owned());
        }
        let sites = json!({"bac": {"org_id": north}, "nam": {"org_id": south}});
        settings.insert("content.sites".to_owned(), sites.to_string());
        for (name, value) in &settings {
            set(&world, name, value).await.unwrap();
        }
        let units = [world.root, world.north, world.south];
        let (mut entries, mut terms) = (Vec::new(), Vec::new());
        for kind in ["page", "post"] {
            for slug in SLUGS {
                let unit = rng.pick(&units).as_uuid();
                let one = draft(&world.app, "boss", unit, kind, slug).await;
                call(&world.app, "POST", &format!("/entries/{one}/publish"), "boss", None).await;
                entries.push(one);
            }
        }
        for kind in ["category", "tag"] {
            for slug in SLUGS {
                let unit = *rng.pick(&units);
                let one = term(&world.app, "boss", unit.as_uuid(), kind, slug, None).await;
                world.post("boss", unit, &format!("nuoi-{kind}-{slug}"), &[&one], &[]).await;
                terms.push(one);
            }
        }
        let mut orders: BTreeMap<String, String> = BTreeMap::new();
        let mut before = everything(&world).await;
        let (mut held, mut refusals) = (0, 0);
        for step in 0..steps {
            let mut setting = None;
            let (what, done) = match rng.below(12) {
                kind @ 0..=4 => {
                    let (name, value) = if kind < 2 {
                        let scope = *rng.pick(&["post", "category", "tag"]);
                        (format!("content.{scope}_prefix"), (*rng.pick(&PREFIXES)).to_owned())
                    } else {
                        let sites = json!({"bac": rng.site(north), "nam": rng.site(south)});
                        ("content.sites".to_owned(), sites.to_string())
                    };
                    let done = set(&world, &name, &value).await;
                    let what = format!("{name} = {value}");
                    setting = Some((name, value));
                    (what, done)
                }
                5 => {
                    let one = rng.pick(&entries).clone();
                    if let Some(order) = orders.remove(&one) {
                        lift(&world.app, "boss", &order).await;
                        before = everything(&world).await;
                        continue;
                    }
                    let uri = format!("/entries/{one}/restrictions");
                    let (status, body) =
                        call(&world.app, "POST", &uri, "boss", Some(complaint())).await;
                    if let Some(order) = body["data"]["restriction"]["id"].as_str() {
                        orders.insert(one.clone(), order.to_owned());
                    }
                    let done = if status.is_success() { Ok(()) } else { Err(body.to_string()) };
                    (format!("ẩn {one}"), done)
                }
                kind @ 6..=8 => {
                    let one = rng.pick(&entries).clone();
                    if kind == 8 {
                        let change = json!({"slug": rng.pick(&SLUGS)});
                        let uri = format!("/entries/{one}");
                        call(&world.app, "PATCH", &uri, "boss", Some(change)).await;
                    }
                    let action = if kind == 7 { "unpublish" } else { "publish" };
                    let uri = format!("/entries/{one}/{action}");
                    let (status, body) = call(&world.app, "POST", &uri, "boss", None).await;
                    let done = if status.is_success() { Ok(()) } else { Err(body.to_string()) };
                    (format!("{action} {one}"), done)
                }
                9 | 10 => {
                    // Slug thứ ba để hai chuyên mục cùng loại nhường nhau được.
                    let slug = *rng.pick(&["x", "y", "z"]);
                    let one = rng.pick(&terms).clone();
                    let texts = json!({"translations": [{"locale": "vi", "name": "Đổi", "slug": slug}]});
                    let uri = format!("/terms/{one}");
                    let (status, body) =
                        call(&world.app, "PATCH", &uri, "boss", Some(texts)).await;
                    let done = if status.is_success() { Ok(()) } else { Err(body.to_string()) };
                    (format!("chuyên mục / thẻ {one} sang {slug}"), done)
                }
                _ => {
                    let prefix = rng.pick(&PREFIXES).trim_end_matches('/');
                    let from = format!("{prefix}/{}", rng.pick(&SLUGS));
                    let body = json!({"from_path": from, "to_url": "https://example.com/", "status_code": 302});
                    let (status, body) =
                        call(&world.app, "POST", "/redirects", "boss", Some(body)).await;
                    let done = if status.is_success() { Ok(()) } else { Err(body.to_string()) };
                    (format!("chuyển hướng {from}"), done)
                }
            };
            world.settle().await;
            let at = format!("hạt {seed}, bước {step}: {what}; cài đặt {settings:?}");
            match (done, setting) {
                (Ok(()), setting) => {
                    let after = everything(&world).await;
                    assert_eq!(uncovered(&before, &after), Vec::<String>::new(), "{at}");
                    held += after.values().filter(|one| one.0 == 451).count();
                    before = after;
                    settings.extend(setting);
                }
                (Err(why), Some((name, value))) if why.contains(USED) => {
                    refusals += 1;
                    force(&world, &name, Some(&value)).await;
                    let after = everything(&world).await;
                    assert!(!uncovered(&before, &after).is_empty(), "từ chối oan, {at}: {why}");
                    force(&world, &name, settings.get(&name).map(String::as_str)).await;
                    before = everything(&world).await;
                }
                _ => {}
            }
        }
        *tried.lock().unwrap() = (held, refusals);
    })
    .await
    .unwrap();
    tried.into_inner().unwrap()
}

/// Chạy nhiều hơn: `CONTENT_WALK=2,3,4:200` (hạt giống, số bước).
#[tokio::test]
async fn viec_ngau_nhien_giu_451() {
    let walk = std::env::var("CONTENT_WALK").unwrap_or_else(|_| "1,8:60".to_owned());
    let (seeds, steps) = walk.split_once(':').unwrap();
    let mut total = (0, 0);
    for seed in seeds.split(',') {
        let tried = random_walk(seed.parse().unwrap(), steps.parse().unwrap()).await;
        println!("hạt {seed}: {tried:?}");
        total = (total.0 + tried.0, total.1 + tried.1);
    }
    assert!(total.0 > 0 && total.1 > 0, "không thử được gì: {total:?}");
}
