//! Tạo sản phẩm: cả khối trong một transaction, luôn là bản nháp.

use std::collections::BTreeMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Executor, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use modules_common::caller;
use uuid::Uuid;

use crate::attributes::facets;
use crate::categories::fail_if;
use crate::config::Shop;
use crate::entity::Product;
use crate::events::{ProductCreated, VariantCreated, product_subject};
use crate::permissions::CATALOG_PRICES_WRITE;
use crate::price_plans::ledger::Ledger;
use crate::products::{
    CATEGORIES_MAX, NewProduct, ProductFull, ProductService, Status, VARIANTS_MAX,
};
use crate::products_check::{self as check, CheckedText};
use crate::products_write::{self as write, Clash};
use crate::{ai_label, options, scope, search, taxes, variants_facts};

impl ProductService {
    /// Tạo bản nháp. Slug bỏ trống thì làm từ tên, trùng thì thêm `-2`, `-3`…; slug tự đặt mà trùng thì 409. Đặt giá cần thêm
    /// `catalog.prices.write`.
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewProduct,
    ) -> Result<ProductFull, Error> {
        let shop = self.shops.of(tenant).await?;
        let prepared = prepare(&tenant.db().read_latest(), tenant, principal, &shop, input).await?;
        let id = prepared.full.product.id;
        let mut last = None;
        for _ in 0..write::SLUG_RETRIES {
            // Kẹt khoá với lệnh khác thì database huỷ một bên: `write_with_retry` chạy lại bên đó.
            let prepared = &prepared;
            let insert = || async move {
                let transaction = tenant.db().begin_write().await?;
                let made = self.insert_within(&transaction, tenant, principal, prepared).await;
                let done = write::settle(made)?;
                if done.is_ok() {
                    transaction.commit().await?;
                } else {
                    transaction.rollback().await?;
                }
                Ok(done)
            };
            match tenant.db().write_with_retry(insert).await? {
                Ok(made) => return Ok(made),
                Err(Clash::AutoSlug(error)) => last = Some(error),
                Err(Clash::Codes(writing)) => {
                    return Err(write::which_code(tenant, id, &writing).await);
                }
                Err(Clash::Other(error)) => return Err(error),
            }
        }
        Err(last.unwrap_or_else(|| Error::internal("no attempt to create the product was made")))
    }

    /// Ghi sản phẩm đã [`prepare`] trong transaction của bên gọi: quyền ở nút, thương hiệu, danh mục, chữ, biến thể, giá,
    /// event. Không commit.
    pub(crate) async fn insert_within(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        prepared: &Prepared,
    ) -> Result<ProductFull, Clash> {
        let Prepared { full: new, texts, priced } = prepared;
        let priced = *priced;
        let mut full = new.clone();
        ai_label::require_create(transaction, principal, full.product.org_id).await?;
        if priced {
            let at = scope::target(full.product.org_id);
            principal.require_write_at(transaction, &CATALOG_PRICES_WRITE, at).await?;
        }
        if let Some(brand) = full.product.brand_id {
            write::ensure_brand(transaction, tenant, full.product.org_id, brand).await?;
        }
        let rows: Vec<_> = texts.iter().map(|text| text.row.clone()).collect();
        full.product.search_folded = check::search_column(&rows, &full.variants);
        full.product.search_key = check::search_key(&rows, &full.variants);
        transaction.insert(full.product.clone()).exec().await?;
        write::set_categories(transaction, tenant, &full.product, &full.category_ids).await?;
        full.texts = write::insert_texts(transaction, texts.to_vec()).await?;
        full.texts.sort_by(|a, b| a.locale.cmp(&b.locale));
        let asked = ai_label::asked(texts);
        // Sản phẩm mới: mọi bản dịch đều là vừa viết, không phải so chữ mượn nên không cần ngôn ngữ mặc định.
        ai_label::label_texts(transaction, principal, None, &mut full, &asked, "").await?;
        // Theo SKU, không theo thứ tự hiển thị: hai lệnh cùng bộ SKU không chờ vòng nhau trên index duy nhất.
        let mut by_sku: Vec<_> = full.variants.iter().collect();
        by_sku.sort_by(|a, b| a.row.sku_key.cmp(&b.row.sku_key));
        for variant in by_sku {
            write::insert_variant(transaction, variant).await?;
        }
        facets::rebuild(transaction, &full).await?;
        search::sync(transaction, tenant, &mut full).await?;
        let (subject, actor) = (product_subject(full.product.id), Actor::from(principal));
        let ledger =
            Ledger { transaction, tenant, outbox: &self.outbox, actor, now: Timestamp::now() };
        let prices: Vec<_> = full.variants.iter().flat_map(|one| one.prices.clone()).collect();
        ledger.open(&full.product, &prices).await?;
        let event = ProductCreated(Change::created(full.snapshot()));
        self.outbox.record(transaction, tenant, actor, subject.clone(), &event).await?;
        for variant in &full.variants {
            let event = VariantCreated(Change::created(full.variant_snapshot(variant)));
            let actor = Actor::from(principal);
            self.outbox.record(transaction, tenant, actor, subject.clone(), &event).await?;
        }
        Ok(full)
    }
}

/// Sản phẩm mới đã kiểm xong phần không cần khoá.
pub(crate) struct Prepared {
    full: ProductFull,
    texts: Vec<CheckedText>,
    /// Có biến thể mang giá: cần thêm `catalog.prices.write`.
    priced: bool,
}

/// Kiểm dữ liệu của sản phẩm mới và chọn nút của nó; `db` chỉ để tra nút mặc định. Quyền ở nút do
/// [`ProductService::insert_within`] kiểm.
pub(crate) async fn prepare<D: Executor>(
    db: &D,
    tenant: &TenantContext,
    principal: &Principal,
    shop: &Shop,
    input: NewProduct,
) -> Result<Prepared, Error> {
    let (id, tenant_id) = (Uuid::now_v7(), TenantKey::new(tenant.id()));
    let mut problems = Vec::new();
    let texts = check::texts(&input.texts, &[], tenant_id, id, &mut problems);
    let options = options::check(input.options, &mut problems);
    check::ids("category_ids", &input.category_ids, CATEGORIES_MAX, &mut problems);
    let tax_category = input
        .tax_category
        .as_deref()
        .and_then(|given| check::tax_category("tax_category", given, &mut problems));
    if problems.is_empty() {
        taxes::check_known("tax_category", tax_category.as_deref(), shop.law, &mut problems)?;
    }
    if input.variants.len() > VARIANTS_MAX {
        problems.push(too_many_variants());
    }
    fail_if(std::mem::take(&mut problems))?;
    let priced = input.variants.iter().any(|variant| variant.price.is_some());
    let variants = input.variants.into_iter().map(|variant| {
        check::variant(variant, &options, tenant_id, id, shop.currency, &mut problems)
    });
    let variants = variants.collect::<Result<Vec<_>, Error>>()?;
    fail_if(problems)?;
    check::ensure_distinct(&variants)?;
    write::ensure_codes_distinct(&variants)?;
    check::ensure_enabled(shop, &texts, &[])?;
    check::ensure_options_enabled(shop, &options, &[])?;
    let org = match input.org_id {
        Some(org) => org,
        None => principal.default_unit(db, ai_label::create_permission(principal)).await?.as_uuid(),
    };
    let now = Timestamp::now();
    let product = Product {
        id,
        tenant_id,
        org_id: org,
        kind: input.kind.as_str().to_owned(),
        status: Status::Draft.as_str().to_owned(),
        brand_id: input.brand_id,
        tax_category,
        options: options::to_json(&options)?,
        first_active_at: None,
        search_folded: String::new(),
        search_key: String::new(),
        label_exemption: None,
        warranty: None,
        created_at: now,
        updated_at: now,
        created_by: Some(principal.user_id()),
        creator_kind: caller::kind(principal).as_str().to_owned(),
        creator_key_id: principal.api_key_id(),
        deleted_at: None,
        deleted_by: None,
    };
    let mut full = ProductFull {
        product,
        options,
        texts: Vec::new(),
        variants,
        category_ids: input.category_ids,
        image_file_ids: Vec::new(),
        attributes: Vec::new(),
        components: Vec::new(),
        digital: Vec::new(),
        related: Default::default(),
        image_alts: BTreeMap::new(),
        warranty: None,
    };
    variants_facts::ensure_fits(&full)?;
    full.sort_variants();
    Ok(Prepared { full, texts, priced })
}

pub(crate) fn too_many_variants() -> FieldError {
    FieldError::new("variants", "length", "a product has at most {variants_max} variants")
        .with_param("variants_max", VARIANTS_MAX)
}
