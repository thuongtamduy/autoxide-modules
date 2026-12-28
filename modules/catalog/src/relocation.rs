//! Tách một nhánh thành khách riêng, gộp hai khách: từng bảng, từng loại job đi theo thế nào. Bảng, loại job mới thì khai vào đây: bảng
//! không khai chặn mọi lượt tách / gộp, job không khai ở lại khách cũ. Ảnh, file giấy tờ đi theo bản ghi giữ nó, không khai ở đây.
//!
//! Core chép dòng; phần còn lại module làm SAU, khi nghe [`FINISHED`] ([`FixAfter`], và bên nghe của `price_plans`, `search`, `versions`). Event tới lúc gói
//! của khách chưa có module này thì không giao lại: [`CatchUp`] làm lại đủ các việc đó khi module chạy trở lại, nên việc mới nào chờ event này thì
//! cũng phải thêm vào nó.

mod copying;
mod merging;
mod splitting;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::job::{Job as _, JobContext, JobHandler, JobQueue, JobRegistration};
use autoxide_kernel::tenancy::{OrgId, OrgTree, Relocation, TenantContext};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::closing::{self, SettleCategory, SettleGoods, SettleProduct};
use crate::digital::files::DropDigitalFiles;
use crate::documents::files::ReleaseDocumentFiles;
use crate::entity::Category;
use crate::price_plans::job::{self as book, BookPrices};
use crate::readiness::job::{self, CheckSales, START_DAY};
use crate::readiness::notice::TellShops;
use crate::restrictions::clean::CLEAN as CLEAN_RESTRICTIONS;
use crate::restrictions::entity::{Restriction, TargetKind};
use crate::search::finder;
use crate::search::refresh::{RefreshLists, Refresher, Which};
use crate::versions::clean::CLEAN as CLEAN_VERSIONS;
use crate::versions::job::KeepVersions;
use crate::{PURGE_TRASH, categories, tree, versions};

pub(crate) use copying::WhileCopying;

/// Event của core, ghi ở khách NHẬN dữ liệu khi lượt tách / gộp đã xong.
pub(crate) const FINISHED: &str = "kernel.relocation_finished";

pub(crate) fn relocation() -> Relocation {
    Relocation::new()
        .by_org(&["catalog_product"])
        // Danh mục, thương hiệu, thuộc tính ở nút trên mà hàng của nhánh đang dùng thì chép sang (danh mục kèm mọi danh mục trên nó, nên cờ
        // ẩn không mất), từ đó mỗi bên sửa bản của mình; phần còn lại ở nút trên không sang.
        .shared_tree_from_above(
            "catalog_category",
            "parent_id",
            &[
                ("catalog_product_category", "category_id"),
                ("catalog_category_group", "category_id"),
                ("catalog_rule", "category_id"),
            ],
        )
        .shared_from_above("catalog_brand", &[("catalog_product", "brand_id")])
        .shared_from_above("catalog_attribute", &[("catalog_attribute_value", "attribute_id")])
        // Địa chỉ cũ mang nút của thứ nó trỏ tới; tiền tố cũ mang nút của website, như của `content`.
        .by_org(&["catalog_redirect", "catalog_prefix"])
        .follow("catalog_category_text", "category_id", "catalog_category")
        // Phần của một sản phẩm: đi đúng lúc nó đi.
        .follow("catalog_product_text", "product_id", "catalog_product")
        .follow("catalog_variant", "product_id", "catalog_product")
        .follow("catalog_price", "variant_id", "catalog_variant")
        .follow("catalog_product_category", "product_id", "catalog_product")
        .follow("catalog_product_image", "product_id", "catalog_product")
        // Giá riêng đi theo hàng: giá mà nhánh đặt cho hàng dùng chung ở nút trên thì ở lại cùng hàng đó. Sổ lịch sử theo NÚT: nó còn
        // cả khi hàng đã bị xoá hẳn.
        .follow("catalog_price_plan", "variant_id", "catalog_variant")
        .by_org(&["catalog_price_list", "catalog_price_history"])
        // Giá theo khoảng giờ: dẫn xuất của hai bảng trên, tính lại sau khi chuyển (`search/refresh.rs`).
        .follow("catalog_price_span", "product_id", "catalog_product")
        .follow("catalog_attribute_value", "product_id", "catalog_product")
        .follow("catalog_facet", "product_id", "catalog_product")
        // Nhóm hàng và quy tắc ở nút trên ràng buộc cả nhánh: chép sang hết, để việc tách không nới điều kiện bán nào.
        .binding_below(&["catalog_category_group", "catalog_rule"])
        // Giấy tờ thì KHÔNG: nút trên đứng tên giấy của cơ sở kinh doanh cũ, khách mới là cơ sở khác nên phải nộp giấy của mình (hàng đang bán
        // thiếu giấy thì ngừng bán, sau thời gian bổ sung nếu máy chủ đặt: `readiness/check.rs`).
        .by_org(&["catalog_document"])
        .follow("catalog_document_product", "document_id", "catalog_document")
        .follow("catalog_sale_issue", "product_id", "catalog_product")
        // Combo và gợi ý đi theo sản phẩm mang chúng; món ở nút trên thì ở lại, combo thiếu món thì không bán được cho tới khi gộp về hay
        // thay món.
        .follow("catalog_bundle_item", "product_id", "catalog_product")
        .follow("catalog_related", "product_id", "catalog_product")
        // File bán đi theo hàng; core mang file theo bản ghi `catalog.digital_file:<id dòng>`.
        .follow("catalog_digital_file", "product_id", "catalog_product")
        // Còn hay hết hàng: theo nút của kho, như chính kho đó ở `inventory`.
        .by_org(&["catalog_stock", "catalog_stock_place"])
        // Từ đồng nghĩa là vốn từ chung của khách: khách tách ra có bản chép của nó.
        .copy_on_split(&["catalog_synonym"])
        // Bộ sưu tập theo nút của nó; sản phẩm chọn tay ở nút trên thì ở lại, bộ giữ chỗ của nó và hiện lại khi gộp về.
        .by_org(&["catalog_collection"])
        .follow("catalog_collection_text", "collection_id", "catalog_collection")
        .follow("catalog_collection_product", "collection_id", "catalog_collection")
        // Bản đã đăng, tên người đứng tên giấy tờ trong đó: của nơi đã đăng chúng. Danh mục được chép thì bản cũ của nó ở lại khách cũ.
        .by_org(&["catalog_version", "catalog_document_holder"])
        // Lệnh ẩn đi theo thứ bị ẩn, và được CHÉP khi danh mục dùng chung được chép: tách không làm hiện lại thứ nào. Theo thứ bị ẩn chứ không
        // theo nút, vì lệnh của một chi nhánh trên hàng chung phải ở lại cùng hàng đó. Nút trong các dòng ấy sửa lại sau (`FixAfter`).
        .by_record("catalog_restriction", "target_id")
        .follow_jobs(SettleProduct::KIND, "product_id", "catalog_product")
        .follow_jobs(ReleaseDocumentFiles::KIND, "document_id", "catalog_document")
        // Dòng đã xoá nên không đi đâu nữa: file của nó ở lại khách cũ.
        .stay_jobs(&[DropDigitalFiles::KIND])
        // Danh mục được chép thì mỗi bên tự đóng / mở bản ảnh của mình.
        .copy_jobs(SettleCategory::KIND, "category_id", "catalog_category")
        .copy_jobs(SettleGoods::KIND, "category_id", "catalog_category")
        // Việc của cả khách; khách mới tự xếp job của mình: lịch của core cho lượt kiểm đầu ngày, event tách / gộp ([`FixAfter`]…) cho hôm nay
        // và cho ba việc kia.
        .stay_jobs(&[
            START_DAY,
            CheckSales::KIND,
            BookPrices::KIND,
            RefreshLists::KIND,
            KeepVersions::KIND,
        ])
        // Lượt báo đã tính hàng lúc còn ở khách cũ. Dòng `catalog_sale_issue` chưa báo thì mang dấu chờ theo, khách mới tự báo.
        .stay_jobs(&[TellShops::KIND])
        // Job của cả database, không của khách nào.
        .ephemeral_jobs(&[PURGE_TRASH])
        .ephemeral_jobs(&[CLEAN_RESTRICTIONS, CLEAN_VERSIONS])
}

/// Nghe [`FINISHED`]: sửa nơi áp dụng của các lệnh ẩn ([`rehome`]), đóng bản đã đăng thừa sau khi gộp
/// ([`versions::end_merged`]) và tính lại khoá tìm của danh mục ([`refresh_category_keys`]); và danh mục mà cha ở một NHÁNH KHÁC (sau khi nút của nó dời chỗ trong cây tổ chức; cha ở nút trên thì được chép sang) nên ở
/// lại khách cũ thì lên cấp một, không thì nó không nằm ở đâu trong cây, và ĐỂ ẨN: khách mới không còn biết tổ tiên ở khách cũ có đang ẩn
/// không, mà danh mục dưới một danh mục ẩn thì chưa từng công khai.
/// Người vận hành xem rồi cho hiện lại. Giao lại event không đổi gì: danh mục đã lên cấp một không còn thiếu cha.
pub(crate) struct FixAfter;

#[autoxide_kernel::async_trait]
impl EventHandler for FixAfter {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let tenant = &event.tenant;
        if event.payload.get("kind").and_then(|kind| kind.as_str()) == Some("split") {
            after_split(tenant).await?;
        } else {
            after_merge(tenant).await?;
        }
        rehome(tenant).await
    }
}

async fn after_split(tenant: &TenantContext) -> Result<(), Error> {
    lift(tenant).await?;
    versions::keep_arrived(tenant).await?;
    // Lịch của core bắt đầu với khách mới từ 0 giờ hôm sau: hàng dựa vào giấy tờ ở lại khách cũ thì phải ngừng bán ngay hôm nay.
    job::plan(&JobQueue::new("catalog"), tenant).await
}

async fn after_merge(tenant: &TenantContext) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    versions::end_merged(&transaction).await?;
    // Hàng vừa sang nay theo cả quy tắc ở các nút trên nó, mà lượt kiểm hôm nay của khách nhận có thể đã chạy xong.
    job::recheck_soon(&JobQueue::new("catalog"), &transaction, tenant).await?;
    transaction.commit().await?;
    refresh_category_keys(tenant).await
}

/// Loại job của [`CatchUp`] (`Manifest::after_missed_events`).
pub(crate) const CATCH_UP: &str = "catalog.catch_up";

/// Làm bù khi module từng tắt với khách (gói chưa có nó lúc tách là ca thường gặp) mà có event đi qua. Core không nói event nào đã lỡ, nên làm mọi việc
/// mà một lượt tách, một lượt gộp, một lần dời nút để lại; việc nào cũng đọc tình trạng lúc này và không đổi gì khi đã đúng.
pub(crate) struct CatchUp {
    pub(crate) refresher: Refresher,
}

pub(crate) fn catch_up(refresher: Refresher) -> JobRegistration {
    // Lâu như lượt giữ bản đã đăng: bản đầu của từng danh mục được ghi ở đây.
    JobRegistration::new(CATCH_UP, Arc::new(CatchUp { refresher }))
        .timeout(std::time::Duration::from_secs(600))
}

#[autoxide_kernel::async_trait]
impl JobHandler for CatchUp {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job.tenant.as_ref();
        let tenant = tenant.ok_or_else(|| Error::internal("catching up belongs to one tenant"))?;
        // Nơi áp dụng của lệnh ẩn trước: cho tới lúc đó một thứ bị ẩn vì lý do pháp lý có thể đang hiện.
        rehome(tenant).await?;
        after_split(tenant).await?;
        after_merge(tenant).await?;
        let transaction = tenant.db().begin_write().await?;
        book::resume(&JobQueue::new("catalog"), &transaction, tenant).await?;
        self.refresher.enqueue(&transaction, tenant, Which::All).await?;
        transaction.commit().await
    }
}

/// Khoá tìm của mọi danh mục, theo chữ đang có. Danh mục dùng chung mà hai khách cùng giữ: lúc gộp core giữ DÒNG của khách nhận, nhưng chữ ở ngôn ngữ
/// chỉ khách kia có thì vẫn sang, nên khoá của dòng thiếu nó. Sản phẩm đi trọn khối, thương hiệu có tên ngay ở dòng: không lệch.
async fn refresh_category_keys(tenant: &TenantContext) -> Result<(), Error> {
    let mut after = Uuid::nil();
    loop {
        let transaction = tenant.db().begin_write().await?;
        let find = transaction.find::<Category>().filter(Category::ID.gt(after));
        // Khoá dòng như lệnh sửa danh mục: không ghi khoá tính từ chữ vừa bị thay.
        let rows = find.order_asc(Category::ID).limit(200).for_update().all().await?;
        let Some(last) = rows.last() else { return transaction.rollback().await };
        after = last.id;
        let mut texts = categories::texts_of(&transaction, rows.iter().map(|row| row.id)).await?;
        for row in rows {
            let texts = texts.remove(&row.id).unwrap_or_default();
            let key = finder::key_of(texts.iter().map(|text| text.name.as_str()));
            if key != row.search_key {
                let update = transaction.update::<Category>().set(Category::SEARCH_KEY, key);
                update.filter(Category::ID.eq(row.id)).exec().await?;
            }
        }
        transaction.commit().await?;
    }
}

async fn lift(tenant: &TenantContext) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    tree::lock(&transaction).await?;
    let rows = transaction.find::<Category>().select((Category::ID, Category::PARENT_ID));
    let rows: Vec<(Uuid, Option<Uuid>)> = rows.all().await?;
    let here: HashSet<Uuid> = rows.iter().map(|(id, _)| *id).collect();
    let orphans = rows.iter().filter(|(_, parent)| parent.is_some_and(|id| !here.contains(&id)));
    let orphans: Vec<Uuid> = orphans.map(|(id, _)| *id).collect();
    if orphans.is_empty() {
        return transaction.rollback().await;
    }
    let mut before = Vec::new();
    for orphan in &orphans {
        before.push(categories::load(&transaction, *orphan).await?);
    }
    let lifted = transaction
        .update::<Category>()
        .set(Category::PARENT_ID, None)
        .set(Category::VISIBLE, false)
        .set(Category::UPDATED_AT, Timestamp::now())
        .filter(Category::ID.is_in(orphans.iter().copied()))
        .exec()
        .await?;
    for before in before {
        let orphan = before.category.id;
        let after = categories::load(&transaction, orphan).await?;
        versions::keep_category(&transaction, tenant, Some(&before), Some(&after)).await?;
        closing::queue_category(&transaction, tenant, orphan).await?;
    }
    transaction.commit().await?;
    tracing::info!(
        count = lifted,
        "categories moved to the top and hidden after a split: review them, then show them again"
    );
    Ok(())
}

/// Nơi áp dụng của các lệnh ẩn, sau khi dữ liệu đổi khách. Không cần biết lượt vừa rồi là tách hay gộp: `target_org_id` không thuộc cây của khách này là
/// dòng vừa được chép sang khi tách, thuộc cây là dòng vừa gộp về cùng nút của nó. `target_org_id` khác nút hiện tại của thứ bị ẩn nghĩa là dòng này là BẢN CHÉP của một
/// danh mục dùng chung (tách), hay vừa gộp về từ bản chép đó:
/// - lệnh "mọi website" mang nút của khách cũ: theo nút mới của thứ bị ẩn;
/// - vừa gộp về: lệnh "mọi website" của khách vừa gộp trên thứ mà khách nhận giữ ở nút trên thì nay chỉ là lệnh của nhánh đó;
/// - vừa tách: lệnh của một nút trên nhánh đã được đặt lại ở nút gốc lúc chép (`splitting.rs`); bản chép của lệnh chỉ dành cho website của nhánh khác thì bỏ, khách cũ vẫn giữ dòng của nó. Bản chép còn lại nhận ID mới: cùng ID thì
///   lúc gộp core chỉ giữ dòng của khách nhận, và lệnh khách kia đã gỡ sẽ xoá mất lệnh bên này còn hiệu lực. `origin_id` nối các bản của một lệnh, để tách rồi gộp nhiều lần không nhân
///   đôi sổ.
///
/// Dòng không phải bản chép thì để nguyên, kể cả khi nơi áp dụng không còn trong cây (nhánh đó đã tách đi): nó thôi ẩn gì, nhưng sổ phải còn đủ
/// hạn. Trong lúc event chưa tới, cờ `whole` đi cùng dòng nên thứ bị ẩn ở mọi website vẫn bị ẩn; lệnh riêng của chính nhánh vừa tách thì website
/// theo nút đã đúng, website cả khách đúng từ lúc event tới. Giao lại event không đổi gì.
async fn rehome(tenant: &TenantContext) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    // Chỉ danh mục được chép; sản phẩm luôn đi hay ở trọn khối.
    let find = transaction.find::<Restriction>();
    let find = find.filter(Restriction::TARGET_KIND.eq(TargetKind::Category.as_str().to_owned()));
    let rows = find.order_asc(Restriction::ID).all().await?;
    let targets: Vec<Uuid> = rows.iter().map(|row| row.target_id).collect();
    let find = transaction.find::<Category>().filter(Category::ID.is_in(targets));
    let homes = find.select((Category::ID, Category::ORG_ID)).all().await?;
    let homes: HashMap<Uuid, Uuid> = homes.into_iter().collect();
    let copied = |row: &Restriction| {
        homes.get(&row.target_id).is_some_and(|home| *home != row.target_org_id)
    };
    let (mut arrived, kept): (Vec<Restriction>, Vec<Restriction>) =
        rows.into_iter().partition(copied);
    // Còn hiệu lực trước, rồi mới gỡ trước: trong các bản chép trùng nhau thì giữ dòng đầu.
    arrived.sort_by_key(|row| std::cmp::Reverse((row.lifted_at.is_none(), row.lifted_at)));
    let mut seen = HashSet::new();
    let (mut gone, mut touched) = (Vec::new(), BTreeSet::new());
    for row in arrived {
        let Some(home) = homes.get(&row.target_id).copied() else { continue };
        let inside = async |unit: Uuid| {
            OrgTree::contains(&transaction, tenant.id(), OrgId::from_uuid(unit)).await
        };
        let here = inside(row.org_id).await?;
        let split = !inside(row.target_org_id).await?;
        let (org, whole) = match (here, row.whole) {
            (true, _) => (row.org_id, row.org_id == home),
            (false, true) => (home, true),
            (false, false) if split => {
                gone.push(row.id);
                continue;
            }
            // Lệnh của một nhánh đã tách đi từ trước: nằm yên trong sổ.
            (false, false) => (row.org_id, false),
        };
        touched.insert(row.target_id);
        let place = (row.origin_id, org, whole);
        if split && !seen.insert(place) {
            // Khách cũ đã có cả hai dòng (từ một lượt tách rồi gộp trước), và vẫn giữ chúng.
            gone.push(row.id);
            continue;
        }
        if !split {
            // Bản chép về lại nơi còn dòng nằm yên mà nó được chép từ đó: dòng về là tình trạng mới hơn (nhánh có thể đã gỡ). Dòng đã gỡ theo một
            // việc khác thì là lịch sử, ở lại.
            let stale = kept.iter().filter(|old| (old.origin_id, old.org_id, old.whole) == place);
            let stale =
                stale.filter(|old| old.lifted_at.is_none() || old.lifted_at == row.lifted_at);
            gone.extend(stale.map(|old| old.id));
        }
        let update = transaction
            .update::<Restriction>()
            .set(Restriction::ORG_ID, org)
            .set(Restriction::WHOLE, whole)
            .set(Restriction::TARGET_ORG_ID, home);
        let update = if split { update.set(Restriction::ID, Uuid::now_v7()) } else { update };
        update.filter(Restriction::ID.eq(row.id)).exec().await?;
    }
    if !gone.is_empty() {
        transaction.delete::<Restriction>().filter(Restriction::ID.is_in(gone)).exec().await?;
    }
    for target in touched {
        closing::queue_category(&transaction, tenant, target).await?;
    }
    transaction.commit().await
}
