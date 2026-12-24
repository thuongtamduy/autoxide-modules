//! Combo trên website: món nào nằm trong nó.

use std::collections::{BTreeSet, HashMap, HashSet};

use autoxide_kernel::db::{Queries as _, TenantRead};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::Schema;
use autoxide_kernel::tenancy::TenantId;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::broken;
use crate::addresses;
use crate::entity::Product;
use crate::images::Urls;
use crate::price_plans::resolve::Prices;
use crate::products::{Kind, ProductFull, assemble};
use crate::public::View;
use crate::public_http::{PublicCatalogAiResponse, PublicImageResponse, picture};
use crate::reader;
use crate::restrictions::Hidden;

/// What a bundle contains.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicComponentResponse {
    /// The variant contained.
    variant_id: Uuid,
    /// How many of it one bundle has.
    #[schema(example = 2)]
    quantity: i32,
    /// Name of its product, in the language asked for when it has one.
    #[schema(example = "Chảo gang")]
    name: String,
    /// Its options in words, such as `26 cm / Black`; empty when the product has none.
    label: String,
    /// Address of its own page (`href` of the product); `null` when the website has no page for it.
    #[schema(example = "/san-pham/chao-gang")]
    href: Option<String>,
    /// Its picture; `null`: none, or its file is not public.
    image: Option<PublicImageResponse>,
    /// AI disclosure of its name and of what its picture shows.
    ai: PublicCatalogAiResponse,
}

/// Sản phẩm của các thành phần, để hiện tên và ảnh.
#[derive(Default)]
pub(crate) struct Contents {
    products: HashMap<Uuid, ProductFull>,
    /// Sản phẩm website này đang bán ở ngôn ngữ này: có trang để dẫn tới.
    listed: HashSet<Uuid>,
}

/// Đọc sản phẩm của mọi thành phần của `full`. Không truy vấn khi nó không phải combo; không thì số câu cố định.
pub(crate) async fn contents(
    read: &TenantRead<'_>,
    view: &View,
    full: &ProductFull,
) -> Result<Contents, Error> {
    let ids = full.components.iter().filter_map(|one| Some(one.part.as_ref()?.product_id));
    // Món bị ẩn vì lý do pháp lý: không nói gì về nó, kể cả tên.
    let ids: BTreeSet<Uuid> = ids.collect();
    let ids = &ids - &view.hidden.among(read, ids.iter().copied()).await?;
    if ids.is_empty() {
        return Ok(Contents::default());
    }
    let rows = read.find::<Product>().filter(Product::ID.is_in(ids.clone())).all().await?;
    let find = read.find::<Product>().filter(view.on_sale(read, None, &[]));
    let listed = find.filter(Product::ID.is_in(ids)).select((Product::ID,)).all().await?;
    let products = assemble(read, rows).await?;
    Ok(Contents {
        products: products.into_iter().map(|full| (full.product.id, full)).collect(),
        listed: listed.into_iter().map(|(id,)| id).collect(),
    })
}

impl Contents {
    /// ID các ảnh có thể hiện.
    pub(crate) fn pictures(&self) -> impl Iterator<Item = Uuid> {
        self.products.values().flat_map(|full| full.image_file_ids.iter().copied())
    }

    /// Các món trong biến thể `variant_id` của combo `full`, theo thứ tự đã đặt.
    pub(crate) fn of(
        &self,
        full: &ProductFull,
        variant_id: Uuid,
        view: &View,
        urls: &Urls,
    ) -> Vec<PublicComponentResponse> {
        let own = full.components.iter().filter(|one| one.row.variant_id == variant_id);
        let shown = own.filter_map(|one| {
            // Hàng chưa từng mở bán thì chưa công khai: không nói gì về nó.
            let known = one.part.as_ref().filter(|part| part.published)?;
            let part = self.products.get(&known.product_id)?;
            // Sản phẩm không còn bán (combo ngừng bán giữ trang) mà chưa từng có tên ở đây thì lấy tên ở ngôn ngữ mặc định.
            let of = |locale: &String| part.texts.iter().find(|text| text.locale == *locale);
            let text =
                of(&view.locale).or_else(|| of(&view.fallback)).or_else(|| part.texts.first())?;
            // Biến thể đang tắt không hiện ở trang của chính nó, nên ở đây cũng không: nhãn của nó có thể là cỡ chưa ra mắt.
            let mut active = part.variants.iter().filter(|one_of| one_of.row.active);
            let variant = active.find(|one_of| one_of.row.id == one.row.component_id)?;
            let own_picture = variant.row.image_file_id.into_iter();
            let pictures = own_picture.chain(part.image_file_ids.iter().copied());
            let page = view.place(addresses::Page::Product, &text.slug, &view.locale);
            Some(PublicComponentResponse {
                variant_id: one.row.component_id,
                quantity: one.row.quantity,
                name: text.name.clone(),
                label: reader::label(&part.options, &variant.choice, &view.locale, &view.fallback),
                href: self.listed.contains(&part.product.id).then_some(page.href),
                image: pictures.into_iter().find_map(|id| picture(part, urls, view, id)),
                ai: PublicCatalogAiResponse::of(&text.ai_label, text.ai_reviewed),
            })
        });
        shown.collect()
    }
}

/// Bỏ giá của các biến thể combo không mua được lúc này, để không chỗ nào hiện chúng. Combo mà MỌI biến thể đều không mua được thì giữ:
/// trang của nó còn mở, ghi là chưa mua được. Không truy vấn khi không có combo.
pub(crate) async fn drop_unavailable(
    read: &TenantRead<'_>,
    products: &[ProductFull],
    prices: &mut Prices,
    hidden: &Hidden,
) -> Result<(), Error> {
    let mut all: HashMap<Uuid, Uuid> = HashMap::new();
    let mut bundles: Vec<Vec<Uuid>> = Vec::new();
    let mut tenant = None;
    for full in products {
        if !full.is_active() || full.product.kind != Kind::Bundle.as_str() {
            continue;
        }
        let active = full.variants.iter().filter(|variant| variant.row.active);
        let priced = active.map(|variant| variant.row.id).filter(|id| prices.of(*id).is_some());
        let priced: Vec<Uuid> = priced.collect();
        all.extend(priced.iter().map(|id| (*id, full.product.org_id)));
        bundles.push(priced);
        tenant = Some(TenantId::from_uuid(full.product.tenant_id.as_uuid()));
    }
    let Some(tenant) = tenant.filter(|_| !all.is_empty()) else { return Ok(()) };
    let broken = broken(read, tenant, &all, hidden).await?;
    for variants in bundles {
        if variants.iter().any(|id| !broken.contains(id)) {
            for id in variants.iter().filter(|id| broken.contains(id)) {
                prices.forget(*id);
            }
        }
    }
    Ok(())
}
