//! Thùng rác của sản phẩm (cơ chế của core, `AUTOXIDE_TRASH_RETENTION_DAYS`). Sản phẩm, chữ và biến thể vào ra cùng nhau; giá,
//! danh mục, ảnh ở nguyên tới khi xoá hẳn.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::trash::Purge;
use autoxide_kernel::db::{Cond, Queries as _, TenantTx, is_unique_violation};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use uuid::Uuid;

use crate::attributes::entity::AttributeValue;
use crate::attributes::{facets, values};
use crate::entity::{Price, Product, ProductCategory, ProductImage, ProductText, Variant};
use crate::events::{ProductDeleted, ProductPurged, ProductRestored, product_subject};
use crate::permissions::CATALOG_DELETE;
use crate::price_plans::entity::PricePlan;
use crate::products::{
    ProductFull, ProductService, assemble, assemble_one, ensure_never_on_sale, not_found,
};
use crate::products_write::{self as write, Clash};
use crate::restrictions::{self, entity::TargetKind};
use crate::{ai_label, price_spans, related, scope, search, stock};
use crate::{bundles, closing, collections, digital, documents};

impl ProductService {
    /// Đưa sản phẩm vào thùng rác: nhả SKU, mã vạch, slug. Từng mở bán thì không xoá được
    /// ([`ensure_never_on_sale`]).
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        // Kẹt khoá với lệnh khác thì database huỷ một bên: chạy lại bên đó.
        let attempt = || self.delete_once(tenant, principal, id, expected);
        tenant.db().write_with_retry(attempt).await?;
        self.images.settle_product_now(tenant, Actor::from(principal), id).await;
        Ok(())
    }

    /// Một lượt xoá trong transaction của nó; chạy lại được.
    async fn delete_once(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let found = transaction.find::<Product>().filter(Product::ID.eq(id)).for_update().one();
        let product = found.await?.ok_or_else(|| not_found(id))?;
        ai_label::require_delete(&transaction, principal, &product, || not_found(id)).await?;
        if expected.is_some_and(|expected| expected != product.updated_at) {
            return Err(version::changed());
        }
        ensure_never_on_sale(&product)?;
        restrictions::ensure_none(&transaction, TargetKind::Product, id).await?;
        let full = assemble_one(&transaction, product).await?;
        let by = Some(principal.user_id());
        transaction.trash::<Product>(by).filter(Product::ID.eq(id)).exec().await?;
        let texts = ProductText::PRODUCT_ID.eq(id);
        transaction.trash::<ProductText>(by).filter(texts).exec().await?;
        let variants = Variant::PRODUCT_ID.eq(id);
        transaction.trash::<Variant>(by).filter(variants).exec().await?;
        let event = ProductDeleted(Change::deleted(full.snapshot()));
        let (subject, actor) = (product_subject(id), Actor::from(principal));
        self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        closing::queue_product(&transaction, tenant, id).await?;
        transaction.commit().await
    }

    /// Lấy sản phẩm ra khỏi thùng rác, trạng thái như lúc xoá. SKU, mã vạch hay slug đã bị sản phẩm khác lấy: 409, và nó ở lại
    /// thùng rác.
    pub(crate) async fn restore(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<ProductFull, Error> {
        let attempt = || self.restore_once(tenant, principal, id);
        match tenant.db().write_with_retry(attempt).await? {
            Ok(full) => {
                self.images.settle_product_now(tenant, Actor::from(principal), id).await;
                Ok(full)
            }
            Err(Clash::Codes(writing)) => Err(write::which_code(tenant, id, &writing).await),
            Err(Clash::AutoSlug(error) | Clash::Other(error)) => Err(error),
        }
    }

    /// Một lượt khôi phục trong transaction của nó; chạy lại được.
    async fn restore_once(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Result<ProductFull, Clash>, Error> {
        let transaction = tenant.db().begin_write().await?;
        let mut full = trashed(&transaction, principal, id).await?;
        values::lock_and_reload(&transaction, &mut full).await?;
        let done = self.restore_in(&transaction, tenant, principal, &full).await;
        if let Err(clash) = write::settle(done)? {
            transaction.rollback().await?;
            return Ok(Err(clash));
        }
        let find = transaction.find::<Product>().filter(Product::ID.eq(id));
        let product = find.one().await?.ok_or_else(|| not_found(id))?;
        let restored = assemble_one(&transaction, product).await?;
        transaction.commit().await?;
        Ok(Ok(restored))
    }

    async fn restore_in(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        full: &ProductFull,
    ) -> Result<(), Clash> {
        let id = full.product.id;
        transaction.restore::<Product>().filter(Product::ID.eq(id)).exec().await?;
        for text in &full.texts {
            let restore = transaction.restore::<ProductText>().filter(ProductText::ID.eq(text.id));
            restore.exec().await.map_err(|error| {
                if is_unique_violation(&error) { write::slug_taken(text) } else { error }
            })?;
        }
        let variants = Variant::PRODUCT_ID.eq(id);
        let restore = transaction.restore::<Variant>().filter(variants);
        restore.exec().await.map_err(write::codes_clash(&full.variants))?;
        facets::rebuild(transaction, full).await?;
        // Lúc nó nằm ở thùng rác, thương hiệu và từ đồng nghĩa có thể đã đổi.
        search::sync(transaction, tenant, &mut full.clone()).await?;
        // Phiên bản mới: ai còn giữ bản đọc trước khi xoá không ghi đè lên bản vừa khôi phục.
        transaction
            .update::<Product>()
            .set(Product::UPDATED_AT, Timestamp::now())
            .filter(Product::ID.eq(id))
            .exec()
            .await?;
        let event = ProductRestored(Change::created(full.snapshot()));
        let (subject, actor) = (product_subject(id), Actor::from(principal));
        self.outbox.record(transaction, tenant, actor, subject, &event).await?;
        closing::queue_product(transaction, tenant, id).await?;
        Ok(())
    }

    /// Xoá hẳn sản phẩm đang ở thùng rác.
    pub(crate) async fn purge_one(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let actor = Actor::from(principal);
        // Khoá nhiều dòng của một sản phẩm: có thể kẹt với bên đang giữ chúng theo thứ tự khác, khi đó làm lại cả lượt.
        let attempt = async || {
            let transaction = tenant.db().begin_write().await?;
            let full = trashed(&transaction, principal, id).await?;
            self.erase(&transaction, tenant, actor, vec![full]).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await?;
        self.images.settle_product_now(tenant, actor, id).await;
        Ok(())
    }

    /// Xoá mọi phần của các sản phẩm `products` (đã khoá, đang ở thùng rác). File ảnh được thôi giữ, và thôi công khai, khi event tới
    /// (`images.rs`).
    async fn erase(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        products: Vec<ProductFull>,
    ) -> Result<(), Error> {
        let ids: Vec<Uuid> = products.iter().map(|full| full.product.id).collect();
        let variants = products.iter().flat_map(|full| full.variants.iter().map(|one| one.row.id));
        let variants: Vec<Uuid> = variants.collect();
        // Giá trước, theo từng lô ID: một lượt dọn có thể gồm hàng nghìn biến thể.
        for chunk in variants.chunks(500) {
            let of_variants = Price::VARIANT_ID.is_in(chunk.to_vec());
            transaction.delete::<Price>().filter(of_variants).exec().await?;
            let of_variants = PricePlan::VARIANT_ID.is_in(chunk.to_vec());
            transaction.delete::<PricePlan>().filter(of_variants).exec().await?;
        }
        facets::erase(transaction, &variants).await?;
        bundles::erase(transaction, &ids).await?;
        digital::erase(transaction, tenant, &ids).await?;
        related::erase(transaction, &ids).await?;
        price_spans::erase(transaction, &ids).await?;
        collections::erase_products(transaction, &ids).await?;
        documents::erase_products(transaction, &ids).await?;
        let of_products = AttributeValue::PRODUCT_ID.is_in(ids.clone());
        transaction.delete::<AttributeValue>().filter(of_products).exec().await?;
        let of_products = Variant::PRODUCT_ID.is_in(ids.clone());
        transaction.delete::<Variant>().filter(of_products).exec().await?;
        stock::erase(transaction, &variants).await?;
        let of_products = ProductText::PRODUCT_ID.is_in(ids.clone());
        transaction.delete::<ProductText>().filter(of_products).exec().await?;
        let of_products = ProductCategory::PRODUCT_ID.is_in(ids.clone());
        transaction.delete::<ProductCategory>().filter(of_products).exec().await?;
        let of_products = ProductImage::PRODUCT_ID.is_in(ids.clone());
        transaction.delete::<ProductImage>().filter(of_products).exec().await?;
        transaction.purge::<Product>().filter(Product::ID.is_in(ids)).exec().await?;
        for full in products {
            let event = ProductPurged(Change::deleted(full.snapshot()));
            let subject = product_subject(full.product.id);
            self.outbox.record(transaction, tenant, actor, subject, &event).await?;
        }
        Ok(())
    }
}

/// Sản phẩm `id` đang ở thùng rác, đã khoá, người gọi xoá được.
async fn trashed(
    transaction: &TenantTx,
    principal: &Principal,
    id: Uuid,
) -> Result<ProductFull, Error> {
    let find = transaction.find::<Product>().only_deleted().filter(Product::ID.eq(id));
    let product = find.for_update().one().await?.ok_or_else(|| not_found(id))?;
    let org = product.org_id;
    scope::write(principal, transaction, &CATALOG_DELETE, org, || not_found(id)).await?;
    assemble_one(transaction, product).await
}

/// Job dọn thùng rác của kernel gọi vào đây, ở khách của từng sản phẩm. Kiểm lại trong transaction: sản phẩm có thể vừa được khôi
/// phục, hay bị xoá lại (mốc mới).
#[autoxide_kernel::async_trait]
impl Purge for ProductService {
    async fn purge(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
        trashed_before: Timestamp,
    ) -> Result<(), Error> {
        let attempt = async || {
            let transaction = tenant.db().begin_write().await?;
            let due: Cond<Product> = Product::DELETED_AT.lt(Some(trashed_before));
            let find = transaction.find::<Product>().only_deleted();
            let find = find.filter(Product::ID.is_in(ids.to_vec())).filter(due);
            let products = find.order_asc(Product::ID).for_update().all().await?;
            let count = products.len();
            let products = assemble(&transaction, products).await?;
            self.erase(&transaction, tenant, Actor::system(), products).await?;
            transaction.commit().await?;
            Ok(count)
        };
        let count = tenant.db().write_with_retry(attempt).await?;
        tracing::info!(count, "trashed products deleted for good");
        Ok(())
    }
}
