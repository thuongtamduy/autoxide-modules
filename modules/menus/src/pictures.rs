//! Giữ ảnh ô nổi bật của menu: gắn file của module `files` (core) vào menu, khoá `menus.menu:<id menu>`. File gắn vào menu thì thuộc
//! về website: không mất theo tài khoản người tải lên, và đi theo menu khi tách / gộp khách.
//!
//! - Gắn vào MENU, không vào từng mục: mục bị xoá, thêm lại suốt, còn ảnh của menu là một tập.
//! - Sau mỗi lần ghi menu ([`Pictures::settle`]), và "cố hết sức": `files` chỉ cho gắn file người gọi xem được, mà menu nhận cả ảnh
//!   người sửa không xem được. Ảnh chưa gắn được thì được thử lại ở lần ghi sau, bằng quyền của người ghi. Vì vậy menu có từ trước bản
//!   này tự gắn ảnh ở lần sửa kế tiếp.
//! - Gỡ thì không đòi quyền; event của chính module gỡ lại lần nữa, nên `files` lỗi thoáng qua không để sót liên kết.
//! - Bỏ ảnh khỏi menu, hay xoá menu, không đóng file: ảnh lấy từ thư viện, nơi khác của website có thể đang dùng mà không gắn.

use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_files::api::{Attachments, RecordKey};
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::{Delivered, Event as _, EventHandler};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::Item;
use crate::events::{MenuDeleted, MenuUpdated};

const RECORD_KIND: &str = "menus.menu";
/// Số file mỗi trang khi đọc liên kết.
const PAGE: u32 = 100;

/// Handle tới liên kết file; `files` vắng mặt thì không làm gì.
#[derive(Clone, Default)]
pub(crate) struct Pictures {
    attachments: Option<Arc<dyn Attachments>>,
}

impl Pictures {
    pub(crate) fn new(attachments: Option<Arc<dyn Attachments>>) -> Self {
        Pictures { attachments }
    }

    /// Menu `menu_id` vừa được `principal` ghi (đã commit): gắn ảnh nó dùng mà chưa gắn, gỡ ảnh không còn dùng. Lỗi chỉ ghi log: lệnh
    /// ghi đã xong.
    pub(crate) async fn settle(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        menu_id: Uuid,
    ) {
        if let Err(error) = self.align(tenant, Some(principal), menu_id).await {
            tracing::warn!(menu_id = %menu_id, %error, "menus: holding the images of a menu failed; the next write tries again");
        }
    }

    /// `holder`: người gắn ảnh còn thiếu; `None`: chỉ gỡ.
    async fn align(
        &self,
        tenant: &TenantContext,
        holder: Option<&Principal>,
        menu_id: Uuid,
    ) -> Result<(), Error> {
        let Some(attachments) = self.attachments.as_deref() else { return Ok(()) };
        let record = RecordKey::new(RECORD_KIND, menu_id)?;
        // Đọc liên kết TRƯỚC, mục SAU: lệnh khác thêm ảnh rồi gắn xong giữa hai lần đọc thì thấy ảnh đang dùng, không gỡ nhầm.
        let mut linked = linked(attachments, tenant, &record).await?;
        // `read_latest`: vừa ghi xong thì phải thấy bản mới nhất.
        let used: Vec<(Option<Uuid>,)> = tenant
            .db()
            .read_latest()
            .find::<Item>()
            .filter(Item::MENU_ID.eq(menu_id))
            .filter(Item::FEATURE_FILE_ID.is_not_null())
            .select((Item::FEATURE_FILE_ID,))
            .all()
            .await?;
        let used: BTreeSet<Uuid> = used.into_iter().filter_map(|(file,)| file).collect();
        if let Some(principal) = holder {
            for file_id in used.iter().filter(|id| !linked.contains(id)) {
                match attachments.attach(tenant, principal, &record, *file_id).await {
                    Ok(_) => {}
                    // File không có, hay người gọi không xem được: bỏ qua ảnh này.
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    // Người gọi không có quyền nào của `files`: mọi ảnh sau cũng vậy.
                    Err(error)
                        if matches!(
                            error.kind(),
                            ErrorKind::Forbidden | ErrorKind::Unauthenticated
                        ) =>
                    {
                        break;
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        linked.retain(|id| !used.contains(id));
        // Gỡ không đòi quyền (module chủ bản ghi đã kiểm); không có người gọi thật thì ghi là hệ thống.
        let nobody = Principal::new(Uuid::nil(), Vec::<String>::new());
        for file_id in linked {
            attachments.detach(tenant, holder.unwrap_or(&nobody), &record, file_id).await?;
        }
        Ok(())
    }
}

/// Mọi file đang gắn vào `record`.
pub(crate) async fn linked(
    attachments: &dyn Attachments,
    tenant: &TenantContext,
    record: &RecordKey,
) -> Result<Vec<Uuid>, Error> {
    let mut linked = Vec::new();
    let mut page = PageRequest::first(PAGE, Order::Asc);
    loop {
        let found = attachments.list(tenant, record, &page).await?;
        let full = found.data.len() >= PAGE as usize;
        linked.extend(found.data.into_iter().map(|file| file.id));
        match linked.last() {
            Some(last) if full => page = PageRequest::first(PAGE, Order::Asc).after(*last),
            _ => return Ok(linked),
        }
    }
}

/// Event của chính module: gỡ ảnh menu không còn dùng (menu đã xoá: gỡ hết). Chạy lại an toàn.
#[autoxide_kernel::async_trait]
impl EventHandler for Pictures {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let subject =
            event.subject.as_deref().and_then(|subject| subject.strip_prefix("menus.menu:"));
        let Some(menu_id) = subject.and_then(|id| Uuid::try_parse(id).ok()) else { return Ok(()) };
        self.align(&event.tenant, None, menu_id).await
    }
}

/// Event mà [`Pictures`] nghe.
pub(crate) fn watched_events() -> [&'static str; 2] {
    [MenuUpdated::NAME, MenuDeleted::NAME]
}
