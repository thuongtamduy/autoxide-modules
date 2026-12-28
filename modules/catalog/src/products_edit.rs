//! Sửa sản phẩm: MỘT đường cho mọi thay đổi ([`ProductService::edit`]) — khoá dòng, kiểm quyền và phiên bản, ghi, kiểm lại điều
//! kiện bán nếu đang bán, đổi phiên bản, ghi event. Thêm một loại thay đổi mới là thêm một nhánh của [`Edit`].

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Change, Event};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use uuid::Uuid;

use crate::ai_label::{self, AiLabel};
use crate::attributes::facets;
use crate::attributes::values::{self, AttributeChanges};
use crate::bundles::{self, ComponentInput};
use crate::categories::{check_removed, fail_if};
use crate::config::Shop;
use crate::digital::{self, DigitalEdit};
use crate::entity::{Product, ProductText, Variant};
use crate::events::{
    ProductStatusChanged, ProductUpdated, VariantCreated, VariantDeleted, VariantUpdated,
    product_subject,
};
use crate::options::{self, Choice, OptionInput};
use crate::permissions::{
    CATALOG_DIGITAL_WRITE, CATALOG_PRICES_WRITE, CATALOG_PUBLISH, CATALOG_WRITE,
};
use crate::price_plans::ledger::{Ledger, ListChange};
use crate::prices::{self, PriceInput};
use crate::products::{
    CATEGORIES_MAX, IMAGES_MAX, Kind, Missing, ProductFull, ProductService, Size, Status,
    TextInput, VARIANTS_MAX, VariantInput, assemble_one, ensure_never_on_sale, missing_for_sale,
    not_found,
};
use crate::products_diff::{prices_changed, searched, seen};
use crate::products_new::too_many_variants;
use crate::products_write::{self as write, Clash};
use crate::readiness;
use crate::related::{self, RelatedChanges};
use crate::restrictions::{self, entity::TargetKind};
use crate::search;
use crate::seo::meta::Seo;
use crate::seo::{self, edit::Alts};
use crate::variants_facts::{self, FactChanges};
use crate::variants_warranty::{self, WarrantyEdit};
use crate::{codes, price_spans, products_check as check, scope, stock, taxes, versions};

/// Trường gửi lên để đổi: vắng là giữ, `Some(None)` là bỏ giá trị.
pub(crate) type Patch<T> = Option<Option<T>>;

#[derive(Debug, Clone, Default)]
pub(crate) struct Details {
    pub kind: Option<Kind>,
    pub brand_id: Patch<Uuid>,
    pub tax_category: Patch<String>,
    /// Thay cả danh sách tuỳ chọn; biến thể có sẵn chuyển theo (`options::remap`).
    pub options: Option<Vec<OptionInput>>,
    /// Thay cả danh sách danh mục.
    pub category_ids: Option<Vec<Uuid>>,
    pub upsert: Vec<TextInput>,
    pub remove_locales: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct VariantChanges {
    pub sku: Option<String>,
    pub barcode: Patch<String>,
    pub choice: Option<Choice>,
    pub active: Option<bool>,
    pub weight_grams: Patch<i32>,
    pub length_mm: Patch<i32>,
    pub width_mm: Patch<i32>,
    pub height_mm: Patch<i32>,
    pub image_file_id: Patch<Uuid>,
    pub facts: FactChanges,
}

/// Một thay đổi trên sản phẩm.
#[derive(Debug, Clone)]
pub(crate) enum Edit {
    Details(Details),
    /// Thay cả danh sách ảnh (đã kiểm và gắn ở `images.rs`).
    Images(Vec<Uuid>),
    AddVariant(VariantInput),
    Variant(Uuid, VariantChanges),
    RemoveVariant(Uuid),
    SetPrice(Uuid, PriceInput),
    RemovePrice(Uuid, Option<String>),
    /// Giá trị thuộc tính của sản phẩm hay của một biến thể.
    Attributes(AttributeChanges),
    /// Thay danh sách thành phần của một biến thể combo.
    Components(Uuid, Vec<ComponentInput>),
    /// Gợi ý mua kèm.
    Related(RelatedChanges),
    /// Mở bán (`true`) hay ngừng bán.
    Sale(bool),
    /// Thay SEO của một ngôn ngữ (đã kiểm, ở dạng lưu: `seo/meta.rs`).
    Seo(String, Seo),
    /// Thay chữ mô tả của một ảnh, mọi ngôn ngữ.
    Alts(Uuid, Alts),
    /// Lý do luật miễn ghi nhãn (mã trong gói luật), hay bỏ nó.
    LabelExemption(Option<String>),
    /// File và điều kiện tải của một biến thể hàng số.
    Digital(Uuid, DigitalEdit),
    /// Đặt hay bỏ bảo hành.
    Warranty(WarrantyEdit),
    /// Đổi nhãn thuế (đã kiểm), chỉ khi nó đang là `from` (vắng: dù đang là gì; `Some(None)`: chưa có nhãn).
    TaxCategory {
        from: Patch<String>,
        to: Option<String>,
    },
}

impl Edit {
    /// Permission cần có ở nút của sản phẩm. Thêm biến thể kèm giá cần cả hai.
    fn permissions(&self) -> &'static [&'static ScopedPermission] {
        match self {
            Edit::SetPrice(..) | Edit::RemovePrice(..) => &[&CATALOG_PRICES_WRITE],
            Edit::AddVariant(input) if input.price.is_some() => {
                &[&CATALOG_WRITE, &CATALOG_PRICES_WRITE]
            }
            Edit::Sale(_) | Edit::LabelExemption(_) => &[&CATALOG_PUBLISH],
            Edit::Digital(..) => &[&CATALOG_DIGITAL_WRITE],
            _ => &[&CATALOG_WRITE],
        }
    }
}

/// Transaction đang sửa và người làm: đi cùng nhau qua mọi bước.
#[derive(Clone, Copy)]
pub(crate) struct Work<'a> {
    pub transaction: &'a TenantTx,
    pub tenant: &'a TenantContext,
    pub principal: &'a Principal,
    pub shop: &'a Shop,
    /// MỘT giờ cho cả lệnh, đọc sau khi khoá sản phẩm (`edit_in`): ghi sổ giá tới giờ và đặt giá mới phải cùng nói về một lúc, không
    /// thì mốc hẹn rơi vào giữa hai lần đọc giờ sẽ bị bỏ sót rồi đè lên giá vừa đặt.
    now: Timestamp,
}

impl ProductService {
    /// Làm `edit` trên sản phẩm `id`, trả khối sau khi sửa. `expected`: phiên bản đọc được (`If-Match`).
    pub(crate) async fn edit(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        edit: Edit,
        expected: Option<Timestamp>,
    ) -> Result<ProductFull, Error> {
        let shop = self.shops.of(tenant).await?;
        // Ở transaction riêng: lệnh sửa bị 412 vì giá vừa lên theo lịch thì sổ vẫn được ghi, người gửi đọc lại thấy giá mới.
        self.book_due_prices(tenant, id).await?;
        let mut last = None;
        for _ in 0..write::SLUG_RETRIES {
            let (shop, change) = (&shop, &edit);
            let attempt = || self.edit_once(tenant, principal, shop, id, change, expected);
            match tenant.db().write_with_retry(attempt).await? {
                Ok(full) => return Ok(full),
                Err(Clash::AutoSlug(error)) => last = Some(error),
                Err(Clash::Codes(writing)) => {
                    return Err(write::which_code(tenant, id, &writing).await);
                }
                Err(Clash::Other(error)) => return Err(error),
            }
        }
        Err(last.unwrap_or_else(|| Error::internal("no attempt to change the product was made")))
    }

    /// Như [`edit`](Self::edit) nhưng trong transaction của bên gọi (nhập file): cùng khoá, quyền, phiên bản, điều kiện bán
    /// và event. Không commit; lỗi thì bên gọi bỏ cả transaction.
    #[allow(clippy::too_many_arguments)] // Đúng các tham số của `edit`, thêm transaction và cấu hình đã đọc.
    pub(crate) async fn edit_within(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        shop: &Shop,
        id: Uuid,
        edit: Edit,
        expected: Option<Timestamp>,
    ) -> Result<ProductFull, Clash> {
        let now = Timestamp::now();
        let work = Work { transaction, tenant, principal, shop, now };
        self.edit_in(&work, id, edit, expected).await
    }

    /// Một lượt sửa trong transaction của nó; chạy lại được (`write_with_retry`) vì đọc lại mọi thứ sau khi khoá.
    async fn edit_once(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        shop: &Shop,
        id: Uuid,
        edit: &Edit,
        expected: Option<Timestamp>,
    ) -> Result<Result<ProductFull, Clash>, Error> {
        let transaction = tenant.db().begin_write().await?;
        let now = Timestamp::now();
        let work = Work { transaction: &transaction, tenant, principal, shop, now };
        let done = write::settle(self.edit_in(&work, id, edit.clone(), expected).await)?;
        if done.is_ok() {
            transaction.commit().await?;
        } else {
            transaction.rollback().await?;
        }
        Ok(done)
    }

    async fn edit_in(
        &self,
        work: &Work<'_>,
        id: Uuid,
        edit: Edit,
        expected: Option<Timestamp>,
    ) -> Result<ProductFull, Clash> {
        let transaction = work.transaction;
        let found = transaction.find::<Product>().filter(Product::ID.eq(id)).for_update().one();
        let product = found.await?.ok_or_else(|| not_found(id))?;
        let work = &Work { now: Timestamp::now(), ..*work };
        for permission in edit.permissions() {
            let (org, hidden) = (product.org_id, || not_found(id));
            if permission.name() == CATALOG_WRITE.name() {
                // Hay `catalog.write_own` với bản nháp của chính mình.
                ai_label::require_write(transaction, work.principal, &product, hidden).await?;
            } else {
                scope::write(work.principal, transaction, permission, org, hidden).await?;
            }
        }
        // Ghi sổ giá đã tới giờ TRƯỚC khi so phiên bản và sửa gì: giá niêm yết có thể vừa đổi theo lịch, và sổ phải chốt theo tình trạng
        // bán lúc đó.
        let settled = self.ledger(work).settle(vec![product]).await?;
        let product = settled.into_iter().next().ok_or_else(|| not_found(id))?;
        if expected.is_some_and(|expected| expected != product.updated_at) {
            return Err(version::changed().into());
        }
        let before = assemble_one(transaction, product).await?;
        let mut full = before.clone();
        let opening = matches!(edit, Edit::Sale(true));
        let mut asked = Vec::new();
        match edit {
            Edit::Details(details) => asked = self.details(work, &mut full, details).await?,
            Edit::Images(file_ids) => self.set_images(work, &mut full, file_ids).await?,
            Edit::AddVariant(input) => self.add_variant(work, &mut full, input).await?,
            Edit::Variant(variant, changes) => {
                self.change_variant(work, &mut full, variant, changes).await?;
            }
            Edit::RemoveVariant(variant) => self.remove_variant(work, &mut full, variant).await?,
            Edit::SetPrice(variant, input) => {
                let mut problems = Vec::new();
                let amount = prices::check(&input, work.shop.currency, &mut problems);
                fail_if(problems)?;
                self.change_price(work, &mut full, variant, amount.currency, Some(amount)).await?;
            }
            Edit::RemovePrice(variant, currency) => {
                let mut problems = Vec::new();
                let currency =
                    prices::currency(currency.as_deref(), work.shop.currency, &mut problems);
                fail_if(problems)?;
                self.change_price(work, &mut full, variant, currency, None).await?;
            }
            Edit::Attributes(changes) => {
                changes.variant_id.map(|id| position(&full, id)).transpose()?;
                let done = values::change(transaction, work.tenant, work.shop, &mut full, changes);
                if let Some(event) = done.await? {
                    self.record(work, &full, &event).await?;
                }
            }
            Edit::Components(variant, given) => {
                position(&full, variant)?;
                let done = bundles::change(
                    transaction,
                    work.tenant,
                    work.principal,
                    &mut full,
                    variant,
                    &given,
                );
                if let Some(event) = done.await? {
                    self.record(work, &full, &event).await?;
                }
            }
            Edit::Related(changes) => {
                let done =
                    related::change(transaction, work.tenant, work.principal, &mut full, changes);
                if let Some(event) = done.await? {
                    self.record(work, &full, &event).await?;
                }
            }
            Edit::Sale(on) => change_sale(&mut full, on)?,
            Edit::Seo(locale, seo) => {
                seo::edit::set_seo(transaction, &mut full, &locale, seo).await?;
            }
            Edit::Alts(file, alts) => {
                seo::edit::set_alts(transaction, work.shop, &mut full, file, alts).await?;
            }
            Edit::LabelExemption(reason) => readiness::exempt(work.principal, &mut full, reason)?,
            Edit::Digital(variant, edit) => {
                position(&full, variant)?;
                let (tenant, now) = (work.tenant, work.now);
                let done = digital::change(transaction, tenant, &mut full, variant, edit, now);
                if let Some(event) = done.await? {
                    self.record(work, &full, &event).await?;
                }
            }
            Edit::Warranty(edit) => variants_warranty::change(&mut full, work.shop, &edit)?,
            Edit::TaxCategory { from, to } => {
                let found = full.product.tax_category.as_deref();
                if from.is_some_and(|from| found != from.as_deref()) {
                    return Err(taxes::moved(id, found).into());
                }
                full.product.tax_category = to;
            }
        }
        if opening && restrictions::is_hidden(transaction, work.tenant.id(), id).await? {
            return Err(restrictions::restricted(TargetKind::Product, id).into());
        }
        variants_facts::ensure_fits(&full)?;
        digital::ensure_fits(&full)?;
        readiness::ensure_not_escaping(work, &before, &full).await?;
        let (mut clear, mut asked_now) = (false, None);
        if full.is_active() {
            let placed = before.category_ids != full.category_ids
                || before.product.kind != full.product.kind;
            let conditions = readiness::held(work, &full, opening, placed).await?;
            let missing = missing_for_sale(&full, work.shop.currency, &conditions);
            clear = readiness::clear(work.shop, &full, &conditions);
            asked_now = Some(conditions);
            // Đang bán mà đã thiếu từ trước (khách đổi tiền tệ bán, luật mới có hiệu lực): cho sửa dần, miễn là không thiếu thêm. Lệnh
            // mở bán thì đòi đủ.
            let known = if opening || !before.is_active() || missing.is_empty() {
                Vec::new()
            } else {
                let conditions = readiness::held(work, &before, false, false).await?;
                missing_for_sale(&before, work.shop.currency, &conditions)
            };
            // Còn bán được một cỡ mà tắt nốt cỡ đó là ngừng bán: việc của `catalog.publish`.
            let currency = work.shop.currency;
            let last_one_gone = before.is_active()
                && before.has_sellable_variant(currency)
                && !full.has_sellable_variant(currency);
            if last_one_gone || missing.iter().any(|one| one.worse_than(&known)) {
                return Err(not_ready(missing).into());
            }
        }
        let principal = work.principal;
        ai_label::label_texts(
            transaction,
            principal,
            Some(&before),
            &mut full,
            &asked,
            &work.shop.default_locale,
        )
        .await?;
        if opening {
            ai_label::on_sale(transaction, principal, &mut full, before.is_active()).await?;
        }
        if full == before {
            // Không đổi gì: giữ phiên bản, không event.
            return Ok(before);
        }
        full.sort_variants();
        if clear || before.product.status != full.product.status {
            let conditions = match asked_now {
                Some(conditions) => conditions,
                None => readiness::held(work, &full, false, false).await?,
            };
            readiness::settled(transaction, &before, &full, &conditions, clear).await?;
        }
        let law = (work.tenant, &self.shops);
        seo::former::product(transaction, law, &before, &full).await?;
        let seen = seen(&before) != seen(&full);
        let full = self.save(work, &before, full).await?;
        if seen {
            versions::keep_product(transaction, work.tenant, work.shop, Some(&before), &full)
                .await?;
        }
        Ok(full)
    }

    /// Ghi dòng sản phẩm với phiên bản mới, và event khi phần của chính sản phẩm đổi.
    async fn save(
        &self,
        work: &Work<'_>,
        before: &ProductFull,
        mut full: ProductFull,
    ) -> Result<ProductFull, Error> {
        facets::sync(work.transaction, before, &full).await?;
        let priced = prices_changed(before, &full);
        if searched(before) != searched(&full) {
            search::sync(work.transaction, work.tenant, &mut full).await?;
        }
        let own_part_changed = before.product != full.product
            || before.texts != full.texts
            || before.category_ids != full.category_ids
            || before.image_file_ids != full.image_file_ids
            || before.image_alts != full.image_alts;
        let search = check::search_column(&full.texts, &full.variants);
        let search_key = check::search_key(&full.texts, &full.variants);
        let product = &full.product;
        let update = work
            .transaction
            .update::<Product>()
            .set(Product::KIND, product.kind.clone())
            .set(Product::STATUS, product.status.clone())
            .set(Product::BRAND_ID, product.brand_id)
            .set(Product::TAX_CATEGORY, product.tax_category.clone())
            .set(Product::OPTIONS, product.options.clone())
            .set(Product::FIRST_ACTIVE_AT, product.first_active_at)
            .set(Product::LABEL_EXEMPTION, product.label_exemption.clone())
            .set(Product::WARRANTY, product.warranty.clone())
            .set(Product::SEARCH_FOLDED, search)
            .set(Product::UPDATED_AT, Timestamp::now())
            .filter(Product::ID.eq(product.id));
        // Chỉ khi đổi: mỗi lần ghi cột này, SQLite dựng lại dòng của nó trong chỉ mục tìm, mà đa số lệnh sửa là đổi giá, đổi số đo.
        let update = if search_key == product.search_key {
            update
        } else {
            update.set(Product::SEARCH_KEY, search_key)
        };
        full.product = update.returning().await?.into_iter().next().ok_or_else(version::changed)?;
        if priced {
            let id = full.product.id;
            price_spans::sync(work.transaction, work.tenant, &[id], work.now).await?;
        }
        let change = Change::updated(before.snapshot(), full.snapshot());
        if before.product.status != full.product.status {
            self.record(work, &full, &ProductStatusChanged(change)).await?;
        } else if own_part_changed {
            // Biến thể và giá có event riêng, đã ghi ở bước của chúng.
            self.record(work, &full, &ProductUpdated(change)).await?;
        }
        Ok(full)
    }

    async fn record<E: Event>(
        &self,
        work: &Work<'_>,
        full: &ProductFull,
        event: &E,
    ) -> Result<(), Error> {
        let (subject, actor) = (product_subject(full.product.id), Actor::from(work.principal));
        self.outbox.record(work.transaction, work.tenant, actor, subject, event).await
    }

    /// Trả các nhãn AI người gọi đặt, để ghi sau khi mọi chữ đã ghi xong.
    async fn details(
        &self,
        work: &Work<'_>,
        full: &mut ProductFull,
        details: Details,
    ) -> Result<Vec<(String, AiLabel)>, Clash> {
        let id = full.product.id;
        let mut problems = Vec::new();
        let tenant_id = full.product.tenant_id;
        let texts = check::texts(&details.upsert, &full.texts, tenant_id, id, &mut problems);
        let removed = check_removed(
            &details.remove_locales,
            full.texts.iter().map(|text| text.locale.as_str()),
            texts.iter().map(|text| text.row.locale.as_str()),
            &mut problems,
        );
        let options = details.options.map(|given| options::check(given, &mut problems));
        if let Some(ids) = &details.category_ids {
            check::ids("category_ids", ids, CATEGORIES_MAX, &mut problems);
        }
        if let Some(given) = details.tax_category {
            let field = "tax_category";
            let given =
                given.as_deref().and_then(|given| check::tax_category(field, given, &mut problems));
            if problems.is_empty() && given != full.product.tax_category {
                taxes::check_known(field, given.as_deref(), work.shop.law, &mut problems)?;
            }
            full.product.tax_category = given;
        }
        fail_if(problems)?;
        check::ensure_enabled(work.shop, &texts, &full.texts)?;
        check::ensure_options_enabled(
            work.shop,
            options.as_deref().unwrap_or_default(),
            &full.options,
        )?;
        if let Some(kind) = details.kind {
            bundles::ensure_kind(work.transaction, full, kind).await?;
            full.product.kind = kind.as_str().to_owned();
        }
        if let Some(brand_id) = details.brand_id
            && brand_id != full.product.brand_id
        {
            if let Some(brand) = brand_id {
                write::ensure_brand(work.transaction, work.tenant, full.product.org_id, brand)
                    .await?;
            }
            full.product.brand_id = brand_id;
        }
        if let Some(ids) = details.category_ids
            && ids != full.category_ids
        {
            write::set_categories(work.transaction, work.tenant, &full.product, &ids).await?;
            full.category_ids = ids;
        }
        if let Some(options) = options
            && options != full.options
        {
            self.change_options(work, full, options).await?;
        }
        let asked = ai_label::asked(&texts);
        // Chữ gửi lại y như cũ không phải là sửa.
        let texts: Vec<_> =
            texts.into_iter().filter(|text| !full.texts.contains(&text.row)).collect();
        let mut gone = removed;
        gone.extend(texts.iter().map(|text| text.row.locale.clone()));
        if !gone.is_empty() {
            let delete = work.transaction.delete::<ProductText>();
            let delete = delete.filter(ProductText::PRODUCT_ID.eq(id));
            delete.filter(ProductText::LOCALE.is_in(gone.clone())).exec().await?;
            full.texts.retain(|text| !gone.contains(&text.locale));
            full.texts.extend(write::insert_texts(work.transaction, texts).await?);
            full.texts.sort_by(|a, b| a.locale.cmp(&b.locale));
        }
        Ok(asked)
    }

    /// Đổi danh sách tuỳ chọn: biến thể có sẵn giữ giá trị đang chọn, nhận giá trị đầu của tuỳ chọn mới.
    async fn change_options(
        &self,
        work: &Work<'_>,
        full: &mut ProductFull,
        options: Vec<options::ProductOption>,
    ) -> Result<(), Error> {
        let before = full.variants.clone();
        for variant in &mut full.variants {
            let choice = options::remap(&options, &variant.choice).ok_or_else(|| {
                Error::conflict(
                    "catalog.option_value_in_use",
                    "The variant `{sku}` has a value you removed; change or delete the variant first.",
                )
                .with_param("sku", &variant.row.sku)
            })?;
            if choice != variant.choice {
                variant.row.options = options::to_json(&choice)?;
                variant.row.option_key = options::key(&choice);
                variant.choice = choice;
            }
        }
        check::ensure_distinct(&full.variants)?;
        for (before, after) in before.iter().zip(&full.variants) {
            if before == after {
                continue;
            }
            work.transaction
                .update::<Variant>()
                .set(Variant::OPTIONS, after.row.options.clone())
                .set(Variant::OPTION_KEY, after.row.option_key.clone())
                .filter(Variant::ID.eq(after.row.id))
                .exec()
                .await?;
            let change =
                Change::updated(full.variant_snapshot(before), full.variant_snapshot(after));
            self.record(work, full, &VariantUpdated(change)).await?;
        }
        full.product.options = options::to_json(&options)?;
        full.options = options;
        Ok(())
    }

    async fn set_images(
        &self,
        work: &Work<'_>,
        full: &mut ProductFull,
        file_ids: Vec<Uuid>,
    ) -> Result<(), Error> {
        let mut problems = Vec::new();
        check::ids("file_ids", &file_ids, IMAGES_MAX, &mut problems);
        fail_if(problems)?;
        if file_ids == full.image_file_ids {
            return Ok(());
        }
        full.image_alts.retain(|file, _| file_ids.contains(file));
        let (id, alts) = (full.product.id, &full.image_alts);
        write::set_images(work.transaction, work.tenant, id, &file_ids, alts).await?;
        // Biến thể dùng ảnh vừa bỏ thì không còn ảnh riêng.
        for variant in &mut full.variants {
            if variant.row.image_file_id.is_some_and(|file| !file_ids.contains(&file)) {
                variant.row.image_file_id = None;
                work.transaction
                    .update::<Variant>()
                    .set(Variant::IMAGE_FILE_ID, None)
                    .filter(Variant::ID.eq(variant.row.id))
                    .exec()
                    .await?;
            }
        }
        full.image_file_ids = file_ids;
        Ok(())
    }

    async fn add_variant(
        &self,
        work: &Work<'_>,
        full: &mut ProductFull,
        input: VariantInput,
    ) -> Result<(), Clash> {
        let mut problems = Vec::new();
        if full.variants.len() >= VARIANTS_MAX {
            problems.push(too_many_variants());
        }
        let product = &full.product;
        let currency = work.shop.currency;
        let variant = check::variant(
            input,
            &full.options,
            product.tenant_id,
            product.id,
            currency,
            &mut problems,
        )?;
        fail_if(problems)?;
        full.variants.push(variant.clone());
        check::ensure_distinct(&full.variants)?;
        write::ensure_codes_distinct(&full.variants)?;
        write::insert_variant(work.transaction, &variant).await?;
        self.ledger(work).open(&full.product, &variant.prices).await?;
        let change = Change::created(full.variant_snapshot(&variant));
        self.record(work, full, &VariantCreated(change)).await?;
        Ok(())
    }

    async fn change_variant(
        &self,
        work: &Work<'_>,
        full: &mut ProductFull,
        variant_id: Uuid,
        changes: VariantChanges,
    ) -> Result<(), Clash> {
        let at = position(full, variant_id)?;
        let before = full.variants[at].clone();
        let mut after = before.clone();
        let row = &mut after.row;
        let mut problems = Vec::new();
        if let Some(sku) = &changes.sku {
            row.sku = codes::sku(Some(sku), variant_id, &mut problems);
            row.sku_key = codes::sku_key(&row.sku);
        }
        if let Some(barcode) = changes.barcode {
            row.barcode = codes::barcode(barcode.as_deref(), &mut problems);
        }
        if let Some(choice) = changes.choice {
            options::check_choice(&full.options, &choice, &mut problems);
            row.options = options::to_json(&choice)?;
            row.option_key = options::key(&choice);
            after.choice = choice;
        }
        row.active = changes.active.unwrap_or(row.active);
        for (field, given) in [
            (&mut row.weight_grams, changes.weight_grams),
            (&mut row.length_mm, changes.length_mm),
            (&mut row.width_mm, changes.width_mm),
            (&mut row.height_mm, changes.height_mm),
        ] {
            *field = given.unwrap_or(*field);
        }
        let size = Size {
            weight_grams: row.weight_grams,
            length_mm: row.length_mm,
            width_mm: row.width_mm,
            height_mm: row.height_mm,
        };
        check::size(size, &mut problems);
        variants_facts::apply(row, &changes.facts, &mut problems);
        if let Some(image) = changes.image_file_id {
            if image.is_some_and(|file| !full.image_file_ids.contains(&file)) {
                problems.push(FieldError::new(
                    "image_file_id",
                    "not_found",
                    "must be one of the pictures of the product",
                ));
            }
            row.image_file_id = image;
        }
        fail_if(problems)?;
        if after == before {
            return Ok(());
        }
        full.variants[at] = after.clone();
        check::ensure_distinct(&full.variants)?;
        write::ensure_codes_distinct(&full.variants)?;
        let row = after.row.clone();
        work.transaction
            .update::<Variant>()
            .set(Variant::SKU, row.sku)
            .set(Variant::SKU_KEY, row.sku_key)
            .set(Variant::BARCODE, row.barcode)
            .set(Variant::OPTIONS, row.options)
            .set(Variant::OPTION_KEY, row.option_key)
            .set(Variant::ACTIVE, row.active)
            .set(Variant::IMAGE_FILE_ID, row.image_file_id)
            .set(Variant::WEIGHT_GRAMS, row.weight_grams)
            .set(Variant::LENGTH_MM, row.length_mm)
            .set(Variant::WIDTH_MM, row.width_mm)
            .set(Variant::HEIGHT_MM, row.height_mm)
            .set(Variant::NET_VALUE, row.net_value)
            .set(Variant::NET_UNIT, row.net_unit)
            .set(Variant::NET_COUNT, row.net_count)
            .set(Variant::SHELF_LIFE_VALUE, row.shelf_life_value)
            .set(Variant::SHELF_LIFE_UNIT, row.shelf_life_unit)
            .set(Variant::TRACK_LOTS, row.track_lots)
            .set(Variant::TRACK_SERIALS, row.track_serials)
            .set(Variant::TRACK_EXPIRY, row.track_expiry)
            .filter(Variant::ID.eq(variant_id))
            .exec()
            .await
            .map_err(write::codes_clash([&after]))?;
        let change = Change::updated(full.variant_snapshot(&before), full.variant_snapshot(&after));
        self.record(work, full, &VariantUpdated(change)).await?;
        Ok(())
    }

    async fn remove_variant(
        &self,
        work: &Work<'_>,
        full: &mut ProductFull,
        variant_id: Uuid,
    ) -> Result<(), Error> {
        ensure_never_on_sale(&full.product)?;
        let at = position(full, variant_id)?;
        let gone = full.variants.remove(at);
        write::delete_variants(work.transaction, vec![variant_id]).await?;
        values::drop_variant(work.transaction, full, variant_id).await?;
        bundles::drop_variant(work.transaction, full, variant_id).await?;
        digital::drop_variant(work.transaction, work.tenant, full, variant_id).await?;
        // Sau khi xoá biến thể: xem `stock::erase`.
        stock::erase(work.transaction, &[variant_id]).await?;
        let change = Change::deleted(full.variant_snapshot(&gone));
        self.record(work, full, &VariantDeleted(change)).await
    }

    /// Đặt (`amount`) hay bỏ (`None`) giá niêm yết của biến thể trong `currency`.
    async fn change_price(
        &self,
        work: &Work<'_>,
        full: &mut ProductFull,
        variant_id: Uuid,
        currency: Currency,
        amount: Option<prices::Amount>,
    ) -> Result<(), Error> {
        let at = position(full, variant_id)?;
        let before = full.variants[at].price_in(currency).cloned();
        let ledger = self.ledger(work);
        let product = &full.product;
        let change = ListChange { product, variant_id, before: before.as_ref(), amount };
        let after = ledger.set_list_prices(currency, &[change], None).await?;
        let prices = &mut full.variants[at].prices;
        prices.retain(|price| price.currency != currency.code());
        prices.extend(after.into_iter().flatten());
        prices.sort_by(|a, b| a.currency.cmp(&b.currency));
        Ok(())
    }

    /// Sổ giá, trong transaction của `work`.
    fn ledger<'a>(&'a self, work: &Work<'a>) -> Ledger<'a> {
        Ledger {
            transaction: work.transaction,
            tenant: work.tenant,
            outbox: &self.outbox,
            actor: Actor::from(work.principal),
            now: work.now,
        }
    }
}

fn change_sale(full: &mut ProductFull, on: bool) -> Result<(), Error> {
    let status = &mut full.product.status;
    if on {
        // Mở bán thứ đang bán không đổi gì. Đủ điều kiện hay không: `edit_in` kiểm ngay sau đây.
        *status = Status::Active.as_str().to_owned();
        full.product.first_active_at.get_or_insert_with(Timestamp::now);
        return Ok(());
    }
    if *status == Status::Draft.as_str() {
        return Err(Error::conflict(
            "catalog.product_not_on_sale",
            "The product is a draft: it has never been on sale.",
        ));
    }
    *status = Status::Inactive.as_str().to_owned();
    Ok(())
}

/// 409 kèm mọi thứ còn thiếu trong `errors`.
fn not_ready(missing: Vec<Missing>) -> Error {
    let error = Error::new(
        ErrorKind::Conflict,
        "catalog.not_ready",
        "The product cannot be on sale like this; `errors` lists what is missing. To change a product on sale this way, \
         stop selling it first.",
    );
    missing.into_iter().map(|one| one.problem).fold(error, Error::with_field)
}

fn position(full: &ProductFull, variant_id: Uuid) -> Result<usize, Error> {
    let at = full.variants.iter().position(|variant| variant.row.id == variant_id);
    at.ok_or_else(|| {
        Error::not_found("catalog.variant_not_found", "The product has no variant `{id}`.")
            .with_param("id", variant_id)
    })
}
