//! Dữ liệu về người mà module giữ: `created_by` (ai tạo sản phẩm, cho quyền `_own`) và `deleted_by` (ai đưa sản phẩm vào thùng rác). Tài khoản
//! bị xoá thì bỏ các dấu đó; chạy cả khi module đang tắt. Riêng sổ ẩn vì lý do pháp lý giữ ID người xử lý tới hết hạn luật đặt
//! (`restrictions.rs`). Bản xuất dữ liệu của một người nêu cả ba. File xuất CSV do core giữ và xoá. Bản đã đăng (`versions.rs`) không giữ
//! người sửa: nhật ký của core đã giữ.

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::privacy::{PeoplePage, PersonalData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{Product, ProductText, Variant};
use crate::restrictions::entity::Restriction;

pub(crate) struct People;

#[autoxide_kernel::async_trait]
impl PersonalData for People {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let read = tenant.db().read();
        let find = read.find::<Product>().only_deleted();
        let rows = find.filter(Product::DELETED_BY.eq(Some(user_id))).order_asc(Product::ID);
        let rows = rows.all().await?;
        let trashed =
            rows.iter().map(|row| json!({"product_id": row.id, "deleted_at": row.deleted_at}));
        // Cả sản phẩm trong thùng rác. Chỉ ID và ngày: chữ sản phẩm là của cửa hàng, không phải dữ liệu về người này.
        let find = read.find::<Product>().with_deleted();
        let created = find.filter(Product::CREATED_BY.eq(Some(user_id))).order_asc(Product::ID);
        let created = created.select((Product::ID, Product::CREATED_AT)).all().await?;
        let created = created.iter().map(|(id, at)| json!({"product_id": id, "created_at": at}));
        let handled = Cond::any()
            .with(Restriction::RESTRICTED_BY.eq(user_id))
            .with(Restriction::LIFTED_BY.eq(Some(user_id)))
            .with(Restriction::CONTENT_ERASED_BY.eq(Some(user_id)));
        let find = read.find::<Restriction>().filter(handled).order_asc(Restriction::ID);
        // Việc người đó làm, không kèm căn cứ hay nội dung: đó là hồ sơ của cửa hàng, có thể nhắc tới người khác.
        let restrictions = find.all().await?;
        let restrictions = restrictions.iter().map(|row| {
            let erased = row.content_erased_at.filter(|_| row.content_erased_by == Some(user_id));
            json!({
                "id": row.id,
                "target_id": row.target_id,
                "hidden_at": (row.restricted_by == user_id).then_some(row.created_at),
                "lifted_at": row.lifted_at.filter(|_| row.lifted_by == Some(user_id)),
                "evidence_erased_at": erased,
            })
        });
        Ok(json!({
            "restrictions": restrictions.collect::<Vec<_>>(),
            "products_created": created.collect::<Vec<_>>(),
            "products_moved_to_trash": trashed.collect::<Vec<_>>(),
        }))
    }

    /// Những tài khoản mà phần nhận `USER_DELETED` ở dưới còn dấu để bỏ; mọi ID đều do module tự ghi từ người đang gọi. Sổ ẩn vì lý do pháp lý không tính: dấu ở đó giữ tới hết hạn luật đặt.
    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let trash = || read.find::<Product>().only_deleted();
        let texts = read.find::<ProductText>().only_deleted();
        let variants = read.find::<Variant>().only_deleted();
        Ok(page.merge([
            page.read(read.find::<Product>(), Product::CREATED_BY).await?,
            page.read(trash(), Product::CREATED_BY).await?,
            page.read(trash(), Product::DELETED_BY).await?,
            page.read(texts, ProductText::DELETED_BY).await?,
            page.read(variants, Variant::DELETED_BY).await?,
        ]))
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for People {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user) = deleted_user(event) else { return Ok(()) };
        let transaction = event.tenant.db().begin_write().await?;
        // Sản phẩm trước, như mọi lệnh khác: cùng thứ tự khoá.
        transaction
            .update::<Product>()
            .with_deleted()
            .set(Product::CREATED_BY, None)
            .set(Product::CREATOR_KEY_ID, None)
            .filter(Product::CREATED_BY.eq(Some(user)))
            .exec()
            .await?;
        transaction
            .update::<Product>()
            .only_deleted()
            .set(Product::DELETED_BY, None)
            .filter(Product::DELETED_BY.eq(Some(user)))
            .exec()
            .await?;
        transaction
            .update::<ProductText>()
            .only_deleted()
            .set(ProductText::DELETED_BY, None)
            .filter(ProductText::DELETED_BY.eq(Some(user)))
            .exec()
            .await?;
        transaction
            .update::<Variant>()
            .only_deleted()
            .set(Variant::DELETED_BY, None)
            .filter(Variant::DELETED_BY.eq(Some(user)))
            .exec()
            .await?;
        transaction.commit().await
    }
}
