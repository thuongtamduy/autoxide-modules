//! Tìm sản phẩm ở website: tên, tóm tắt, thương hiệu, SKU, mã vạch, và từ đồng nghĩa người bán khai. Dùng bộ tìm của core
//! (`autoxide_kernel::search`): có dấu hay không đều ra, mỗi từ gõ là đầu một từ của sản phẩm (`da lat` ra `Đà Lạt`), hai database cùng
//! kết quả.
//!
//! Mọi thứ tìm được nằm trong một cột của dòng chữ (`catalog_product_text.search_folded`), ghi cùng transaction với thứ nó chép ([`sync`]). Tên
//! thương hiệu và từ đồng nghĩa dùng chung cho nhiều sản phẩm nên job sửa sau (`refresh.rs`).
//!
//! - `finder.rs`: tìm kiếm chung của trang quản trị, khoá riêng.
//! - `synonyms.rs`: từ đồng nghĩa. `suggest.rs`: gợi ý khi gõ. `refresh.rs`: job tính lại.
//!
//! CHỈ mã của biến thể đang bật: SKU của biến thể đã tắt không được dò ra ở website.

pub(crate) mod finder;
mod http;
pub(crate) mod refresh;
mod suggest;
pub(crate) mod synonyms;
mod tools;

#[cfg(test)]
pub(crate) mod tests;

use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _, RecordInfo, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::find::FinderSource;
use autoxide_kernel::module::{Manifest, StartContext};
use autoxide_kernel::search::{TextSearch, word_key};
use autoxide_kernel::tenancy::{TenantContext, root_of};
use uuid::Uuid;

use self::synonyms::Synonyms;
use crate::entity::{Brand, ProductText, ProductTextLine};
use crate::products::ProductFull;
use crate::public::PublicService;
use crate::{Core, relocation, scope};

/// Khai thêm vào manifest: record, event.
pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest.records([RecordInfo::of::<synonyms::Synonym>()]).events(synonyms::events())
}

/// Đăng ký route, tool MCP, job, event nghe.
pub(crate) fn start(
    context: &mut StartContext<'_>,
    core: &Core,
    public: Arc<PublicService>,
) -> Result<(), Error> {
    let service =
        Arc::new(synonyms::SynonymService::new(context.kernel()?, core.refresher.clone()));
    context.tools(tools::all(&service))?;
    context.routes(http::routes(service))?;
    context.routes(suggest::routes(public))?;
    context.job(refresh::registration(core.refresher.clone()))?;
    context.contribute::<dyn FinderSource>(Arc::new(finder::Products(core.shops.clone())))?;
    context.contribute::<dyn FinderSource>(Arc::new(finder::Categories(core.shops.clone())))?;
    context.contribute::<dyn FinderSource>(Arc::new(finder::Brands))?;
    let moved = Arc::new(refresh::Moved(core.refresher.clone()));
    // Cả khi gói của khách đang chỉ đọc: event bị bỏ qua thì không giao lại, thứ tự và khoá tìm lệch mãi.
    context.subscribe(
        Subscription::new(relocation::FINISHED, moved.clone()).allowed_while_read_only(),
    )?;
    // Module tổ chức của core có thể không có trong chương trình.
    context.subscribe(Subscription::optional(refresh::UNIT_MOVED, moved).allowed_while_read_only())
}

/// Số từ của chữ tìm được dùng: như bộ tìm của core.
const WORDS_MAX: usize = 8;

/// Bộ tìm trên chữ sản phẩm.
pub(crate) const SEARCH: TextSearch<ProductTextLine> =
    TextSearch::new(ProductTextLine::SEARCH_FOLDED, ProductTextLine::ID);

/// Chữ khớp `q`, cùng luật với [`SEARCH`]: cho danh sách sắp theo thứ khác, và cho bộ đếm. Chữ tìm không có từ nào thì không dòng nào khớp.
pub(crate) fn matching(q: &str) -> Cond<ProductText> {
    let key = word_key(q);
    let mut words = key.split_whitespace().take(WORDS_MAX).peekable();
    if words.peek().is_none() {
        return Cond::any();
    }
    words.fold(Cond::all(), |all, word| {
        all.with(ProductText::SEARCH_FOLDED.contains_verbatim(&format!(" {word}")))
    })
}

/// Khoá tìm của một dòng chữ. `more`: thương hiệu và mã, chung mọi ngôn ngữ.
fn key(name: &str, summary: &str, more: &str) -> String {
    word_key(&format!("{name} {more} {summary}"))
}

/// Thương hiệu và mã của biến thể đang bật. Mã có thêm dạng viết liền: gõ `cg26` ra `CG-26`.
fn more(full: &ProductFull, brand: Option<&str>) -> String {
    let mut words = vec![brand.unwrap_or_default().to_owned()];
    let mut codes = BTreeSet::new();
    for variant in full.variants.iter().filter(|variant| variant.row.active) {
        for code in [Some(&variant.row.sku), variant.row.barcode.as_ref()].into_iter().flatten() {
            codes.insert(code.clone());
            codes.insert(code.chars().filter(|one| one.is_alphanumeric()).collect());
        }
    }
    words.extend(codes);
    words.join(" ")
}

/// Đưa khoá tìm của `full` về đúng, trong transaction đã khoá sản phẩm.
pub(crate) async fn sync(
    transaction: &TenantTx,
    tenant: &TenantContext,
    full: &mut ProductFull,
) -> Result<(), Error> {
    let brand = match full.product.brand_id {
        Some(id) => transaction.find::<Brand>().filter(Brand::ID.eq(id)).one().await?,
        None => None,
    };
    let brand = match brand {
        Some(brand) if shares(transaction, tenant, &brand, full.product.org_id).await? => {
            Some(brand)
        }
        _ => None,
    };
    let synonyms = synonyms::load(transaction).await?;
    sync_with(transaction, full, brand.as_ref().map(|brand| brand.name.as_str()), &synonyms).await
}

/// Sản phẩm ở nút `org` có thấy thương hiệu không. Dời một nhánh trong cây tổ chức thì sản phẩm có thể mang thương hiệu của nhánh cũ: website
/// thôi hiện nó, và tên nó không được dò ra bằng ô tìm.
async fn shares(
    transaction: &TenantTx,
    tenant: &TenantContext,
    brand: &Brand,
    org: Uuid,
) -> Result<bool, Error> {
    let everywhere = brand.org_id == org || brand.org_id == root_of(tenant.id()).as_uuid();
    Ok(everywhere || scope::chain(transaction, tenant, org).await?.contains(&brand.org_id))
}

/// Như [`sync`], với thương hiệu và từ đồng nghĩa đã đọc.
async fn sync_with(
    transaction: &TenantTx,
    full: &mut ProductFull,
    brand: Option<&str>,
    synonyms: &Synonyms,
) -> Result<(), Error> {
    let more = more(full, brand);
    for text in &mut full.texts {
        let key = synonyms.added_to(key(&text.name, &text.summary, &more));
        if key != text.search_folded {
            write(transaction, text.id, &key).await?;
            text.search_folded = key;
        }
    }
    Ok(())
}

async fn write(transaction: &TenantTx, id: Uuid, key: &str) -> Result<(), Error> {
    let update = transaction.update::<ProductText>().with_deleted();
    let update = update.set(ProductText::SEARCH_FOLDED, key.to_owned());
    update.filter(ProductText::ID.eq(id)).exec().await?;
    Ok(())
}
