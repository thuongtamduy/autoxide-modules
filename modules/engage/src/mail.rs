//! Bộ gửi mail của core, và cách gửi thư CÙNG transaction của module.
//!
//! [`Mailer::send_in`] xếp thư vào hàng đợi của module `mail` ngay trong transaction ghi: transaction bị huỷ thì không có thư,
//! commit thì đúng một thư. `Mailer::send` (mở transaction riêng) chỉ dùng cho thư không theo sau một lần ghi, và thư
//! `private_recipient` (core không nhận loại này trong transaction); không gọi nó khi đang giữ transaction.

use std::sync::Arc;

use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::mail::{Mail, Mailer};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::TenantContext;

/// Bộ gửi mail dùng chung (`Arc`: mỗi service giữ một con trỏ tới cùng một bộ gửi).
pub(crate) type SharedMailer = Arc<dyn Mailer>;

/// Lấy bộ gửi mail do module `mail` công bố.
pub(crate) fn mailer(context: &StartContext<'_>) -> Result<SharedMailer, Error> {
    context.require::<dyn Mailer>()
}

/// Xếp `mail` cùng `transaction`. `false`: bộ gửi không nhận địa chỉ hay nội dung của thư (lỗi kiểm dữ liệu, chưa chạm database nên
/// transaction vẫn dùng tiếp được) — dùng cho thư mà việc chính không được hỏng theo nó.
pub(crate) async fn try_send_in(
    mailer: &SharedMailer,
    transaction: &TenantTx,
    tenant: &TenantContext,
    mail: Mail,
) -> Result<bool, Error> {
    match mailer.send_in(transaction, tenant, mail).await {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::Validation => {
            // Chỉ tên trường: câu lỗi có thể nhắc lại địa chỉ.
            let fields: Vec<&str> = error.fields().iter().map(|one| one.field.as_str()).collect();
            tracing::warn!(?fields, "a mail was refused by the mail module");
            Ok(false)
        }
        Err(error) => Err(error),
    }
}
