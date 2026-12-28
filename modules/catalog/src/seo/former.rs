//! Địa chỉ cũ (`catalog_redirect`): slug của một sản phẩm, danh mục, thương hiệu đổi thì địa chỉ cũ chuyển hướng, ghi CÙNG
//! transaction với việc đổi. Hành vi như `content` (`terms_moved.rs`), cách ghi gọn hơn:
//!
//! - Dòng trỏ tới ID, không tới một địa chỉ: `resolve` luôn dẫn tới địa chỉ HIỆN TẠI, nên đổi slug bao nhiêu lần cũng một bước,
//!   không có chuỗi hay vòng để viết lại. Đích không hiện trên website thì không dẫn (404), nên không lộ tên của nó.
//! - Thứ đang hiện ở một địa chỉ luôn thắng dòng ở đó. Nó chiếm địa chỉ thì dòng của thứ khác ở CÙNG nút bị bỏ; thứ chưa hiện
//!   (sản phẩm nháp, danh mục ẩn) đi qua mà không lấy.
//! - Khoá của dòng có nút tổ chức: website này dùng lại một slug không làm hỏng địa chỉ cũ của website khác.
//! - Bỏ một ngôn ngữ, xoá danh mục hay thương hiệu khi trang đang hiện: `gone` (410). Đang ẩn thì bỏ hẳn các dòng, vì 410 nói ra rằng
//!   nó từng có.

use autoxide_kernel::db::{Cond, Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::addresses::Page;
use crate::categories::CategoryFull;
use crate::collections::CollectionFull;
use crate::config::Shops;
use crate::entity::Brand;
use crate::products::ProductFull;
use crate::{restrictions, tree};

/// `locale` của slug thương hiệu: một slug cho mọi ngôn ngữ.
pub(crate) const NO_LOCALE: &str = "";

/// Slug cũ của `target_id`.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_redirect", scope = tenant)]
pub(crate) struct Redirect {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của thứ nó trỏ tới.
    pub org_id: Uuid,
    /// `product`, `category`, `brand` hay `collection`.
    pub kind: String,
    pub locale: String,
    pub slug: String,
    pub target_id: Uuid,
    /// Trang đã bỏ hẳn ở ngôn ngữ này.
    pub gone: bool,
    pub created_at: Timestamp,
}

/// Một thứ có địa chỉ, trước hay sau một lệnh.
struct State {
    /// (ngôn ngữ, slug); rỗng: chưa có hay đã xoá.
    slugs: Vec<(String, String)>,
    /// Người đọc mở được (hay từng mở được) trang của nó.
    shown: bool,
}

impl State {
    const NONE: State = State { slugs: Vec::new(), shown: false };

    fn slug_in(&self, locale: &str) -> Option<&str> {
        let found = self.slugs.iter().find(|(known, _)| known == locale);
        found.map(|(_, slug)| slug.as_str())
    }
}

struct Owner {
    kind: Page,
    id: Uuid,
    org_id: Uuid,
    tenant_id: TenantKey,
}

/// Khách và cấu hình của nó, để biết thứ gì luật đang cấm trưng bày. `None`: loại trang mà điều đó không chạm tới.
type Law<'a> = Option<(&'a TenantContext, &'a Shops)>;

/// Sản phẩm vừa đổi từ `before` thành `after`. Sản phẩm chưa từng mở bán không có địa chỉ cũ nào.
pub(crate) async fn product(
    transaction: &TenantTx,
    (tenant, shops): (&TenantContext, &Shops),
    before: &ProductFull,
    after: &ProductFull,
) -> Result<(), Error> {
    let state = |full: &ProductFull| State {
        slugs: full.texts.iter().map(|text| (text.locale.clone(), text.slug.clone())).collect(),
        shown: full.product.first_active_at.is_some(),
    };
    let row = &after.product;
    let owner =
        Owner { kind: Page::Product, id: row.id, org_id: row.org_id, tenant_id: row.tenant_id };
    let (before, after) = (state(before), state(after));
    if !after.shown {
        return Ok(());
    }
    follow(transaction, Some((tenant, shops)), &owner, before, after).await
}

/// Danh mục vừa tạo (`before` là `None`), sửa, chuyển hay xoá (`after` là `None`). Gọi khi các dòng của nó đã ghi xong.
pub(crate) async fn category(
    transaction: &TenantTx,
    (tenant, shops): (&TenantContext, &Shops),
    before: Option<&CategoryFull>,
    after: Option<&CategoryFull>,
) -> Result<(), Error> {
    let Some(row) = after.or(before).map(|full| &full.category) else { return Ok(()) };
    let owner =
        Owner { kind: Page::Category, id: row.id, org_id: row.org_id, tenant_id: row.tenant_id };
    let mut states = [State::NONE, State::NONE];
    for (state, full) in states.iter_mut().zip([before, after]) {
        let Some(full) = full else { continue };
        let slugs = full.texts.iter().map(|text| (text.locale.clone(), text.slug.clone()));
        state.slugs = slugs.collect();
        state.shown =
            full.category.visible && above_visible(transaction, full.category.parent_id).await?;
    }
    let [before, after] = states;
    follow(transaction, Some((tenant, shops)), &owner, before, after).await
}

/// Mọi danh mục từ `parent` lên gốc đều đang hiện.
pub(crate) async fn above_visible(
    transaction: &TenantTx,
    parent: Option<Uuid>,
) -> Result<bool, Error> {
    let Some(parent) = parent else { return Ok(true) };
    let known = tree::with_ancestors(transaction, [parent]).await?;
    Ok(tree::path(&known, parent).is_some_and(|path| path.iter().all(|row| row.visible)))
}

/// Thương hiệu vừa tạo, sửa hay xoá; trang của nó luôn hiện.
pub(crate) async fn brand(
    transaction: &TenantTx,
    before: Option<&Brand>,
    after: Option<&Brand>,
) -> Result<(), Error> {
    let Some(row) = after.or(before) else { return Ok(()) };
    let owner =
        Owner { kind: Page::Brand, id: row.id, org_id: row.org_id, tenant_id: row.tenant_id };
    let state = |brand: Option<&Brand>| match brand {
        Some(brand) => {
            State { slugs: vec![(NO_LOCALE.to_owned(), brand.slug.clone())], shown: true }
        }
        None => State::NONE,
    };
    follow(transaction, None, &owner, state(before), state(after)).await
}

/// Bộ sưu tập vừa tạo, sửa hay xoá. Bộ ẩn hay chưa tới giờ hiện thì chưa có ai biết địa chỉ của nó.
pub(crate) async fn collection(
    transaction: &TenantTx,
    before: Option<&CollectionFull>,
    after: Option<&CollectionFull>,
) -> Result<(), Error> {
    let Some(row) = after.or(before).map(|full| &full.row) else { return Ok(()) };
    let owner =
        Owner { kind: Page::Collection, id: row.id, org_id: row.org_id, tenant_id: row.tenant_id };
    let state = |full: Option<&CollectionFull>| {
        full.map_or(State::NONE, |full| State {
            slugs: full.texts.iter().map(|text| (text.locale.clone(), text.slug.clone())).collect(),
            shown: full.has_been_shown(),
        })
    };
    follow(transaction, None, &owner, state(before), state(after)).await
}

async fn follow(
    transaction: &TenantTx,
    law: Law<'_>,
    owner: &Owner,
    before: State,
    after: State,
) -> Result<(), Error> {
    if before.slugs == after.slugs && (before.shown || !after.shown) {
        return Ok(());
    }
    // Địa chỉ nó đang ở: bỏ dòng của chính nó, và của thứ khác cùng nút khi trang của nó hiện. Bỏ TRƯỚC khi ghi địa chỉ cũ.
    let mut slugs = after.slugs.clone();
    // Thứ tự cố định: hai lệnh không chờ vòng nhau.
    slugs.sort();
    for (locale, slug) in slugs {
        // Danh mục đang ẩn cũng không được nhận slug ấy: cho danh mục trên nó hiện lại là nó hiện theo, mà không đi qua đây.
        let new = before.slug_in(&locale) != Some(slug.as_str());
        let could_show = after.shown || owner.kind == Page::Category;
        let taking = (new && could_show) || (after.shown && !before.shown);
        if let Some(law) = law.filter(|_| taking) {
            restrictions::ensure_address_free(
                transaction,
                law,
                (owner.kind, owner.id),
                &locale,
                &slug,
            )
            .await?;
        }
        let mut taken = Cond::all()
            .with(Redirect::KIND.eq(owner.kind.as_str().to_owned()))
            .with(Redirect::LOCALE.eq(locale.clone()))
            .with(Redirect::SLUG.eq(slug))
            .with(Redirect::ORG_ID.eq(owner.org_id));
        if !after.shown {
            taken = taken.with(Redirect::TARGET_ID.eq(owner.id));
        }
        transaction.delete::<Redirect>().filter(taken).exec().await?;
        if !before.slugs.is_empty() && before.slug_in(&locale).is_none() {
            // Ngôn ngữ thêm lại: địa chỉ cũ của nó thôi báo "đã gỡ".
            mark(transaction, owner, &locale, false).await?;
        }
    }
    let mut old = before.slugs;
    old.sort();
    for (locale, slug) in old {
        match after.slug_in(&locale) {
            Some(now) if now == slug => {}
            Some(_) => leave(transaction, owner, &locale, slug, before.shown, false).await?,
            None if before.shown => {
                leave(transaction, owner, &locale, slug, true, true).await?;
                mark(transaction, owner, &locale, true).await?;
            }
            None => {
                let of_owner = Redirect::TARGET_ID.eq(owner.id);
                let delete = transaction.delete::<Redirect>().filter(of_owner);
                delete.filter(Redirect::LOCALE.eq(locale)).exec().await?;
            }
        }
    }
    Ok(())
}

/// Ghi địa chỉ `slug` mà `owner` vừa rời. Trang chưa hiện thì không đè dòng của thứ khác đang ở đó.
async fn leave(
    transaction: &TenantTx,
    owner: &Owner,
    locale: &str,
    slug: String,
    shown: bool,
    gone: bool,
) -> Result<(), Error> {
    let insert = transaction.insert(Redirect {
        id: Uuid::now_v7(),
        tenant_id: owner.tenant_id,
        org_id: owner.org_id,
        kind: owner.kind.as_str().to_owned(),
        locale: locale.to_owned(),
        slug,
        target_id: owner.id,
        gone,
        created_at: Timestamp::now(),
    });
    let key = [
        Redirect::TENANT_ID.key(),
        Redirect::KIND.key(),
        Redirect::LOCALE.key(),
        Redirect::SLUG.key(),
        Redirect::ORG_ID.key(),
    ];
    let insert = if shown {
        let update = [
            Redirect::TARGET_ID.updated(),
            Redirect::GONE.updated(),
            Redirect::CREATED_AT.updated(),
        ];
        insert.on_conflict_update(key, update)
    } else {
        insert.on_conflict_do_nothing(key)
    };
    insert.exec().await?;
    Ok(())
}

async fn mark(
    transaction: &TenantTx,
    owner: &Owner,
    locale: &str,
    gone: bool,
) -> Result<(), Error> {
    transaction
        .update::<Redirect>()
        .set(Redirect::GONE, gone)
        .filter(Redirect::TARGET_ID.eq(owner.id))
        .filter(Redirect::LOCALE.eq(locale.to_owned()))
        .filter(Redirect::GONE.eq(!gone))
        .exec()
        .await?;
    Ok(())
}

/// Các slug trong `candidates` là địa chỉ cũ của sản phẩm KHÁC `product`: slug tự sinh tránh chúng, để sản phẩm mới trùng tên không cướp link cũ.
pub(crate) async fn taken_by_others(
    transaction: &TenantTx,
    product: Uuid,
    locale: &str,
    candidates: Vec<String>,
) -> Result<Vec<String>, Error> {
    let find = transaction
        .find::<Redirect>()
        .filter(Redirect::KIND.eq(Page::Product.as_str().to_owned()))
        .filter(Redirect::LOCALE.eq(locale.to_owned()))
        .filter(Redirect::SLUG.is_in(candidates))
        .filter(Redirect::TARGET_ID.ne(product));
    let found = find.select((Redirect::SLUG,)).all().await?;
    Ok(found.into_iter().map(|(slug,)| slug).collect())
}
