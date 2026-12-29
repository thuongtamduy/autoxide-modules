//! Các tiền tố địa chỉ từng dùng (`content_prefix`), để đổi tiền tố thì địa chỉ cũ TỰ chuyển hướng.
//!
//! Bài, chuyên mục, thẻ ghi địa chỉ sau tiền tố nên đổi `/blog` thành `/bai-viet` không viết lại dòng nào, và một dòng ở
//! bảng này đủ cho mọi địa chỉ cũ dưới `/blog`: `resolve` thấy địa chỉ không khớp gì thì thử các tiền tố cũ (`public.rs`).
//! Không ghi một chuyển hướng cho từng bài: khách nghìn bài đổi tiền tố là nghìn dòng, và chuyển hướng ở quy ước mới lại phải
//! viết lại.
//!
//! Dòng mang nút của website như mọi dữ liệu khác (nút gốc: tiền tố chung của khách), nên đi theo khi tách / gộp khách và
//! website chỉ nhận tiền tố cũ của nút mình và các nút trên.
//!
//! Ghi ở hai chỗ, cùng một hàm:
//! - mỗi lần ĐĂNG, trong transaction của việc đăng: địa chỉ nào từng công khai thì tiền tố của nó đã ở đây, kể cả khi sau đó
//!   người vận hành đổi biến môi trường;
//! - khi core báo một cài đặt vừa đổi ([`PrefixHistory`]): tiền tố đặt rồi đổi tiếp mà giữa hai lần không đăng gì.
//!
//! Không bao giờ xoá: tiền tố cũ chỉ được xét sau cùng, nên không che gì.

use autoxide_kernel::db::{Cond, Queries as _, Record, TenantKey, TenantRead, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, Event as _, EventHandler};
use autoxide_kernel::tenancy::{OrgId, OrgTree, SettingChanged, TenantContext};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::addresses::{self, AddressBook, Mounts, PREFIXED};
use crate::sites::TENANT_SITES;

/// Event của core: một cài đặt của khách vừa được đặt hay bỏ.
pub(crate) const SETTING_CHANGED: &str = SettingChanged::NAME;

/// Số tiền tố cũ đọc tối đa mỗi lần tra (mới trước): người quản trị đổi tiền tố vài lần trong đời một website.
pub(crate) const READ_MAX: u64 = 200;

/// Một tiền tố website của nút `org_id` đã (hay đang) dùng cho một loại địa chỉ.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_prefix", scope = tenant)]
pub(crate) struct UsedPrefix {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    /// Phạm vi địa chỉ: `post`, `category`, `tag`.
    pub scope: String,
    /// Đã chuẩn; `""`: ngay ở gốc website.
    pub prefix: String,
    pub created_at: Timestamp,
}

/// (nút, phạm vi, tiền tố) đang dùng.
pub(crate) type Used = (Uuid, &'static str, String);

/// Các tiền tố đang dùng của khách và của từng website. Đọc cài đặt: gọi ngoài transaction.
pub(crate) async fn in_use(book: &AddressBook, tenant: &TenantContext) -> Result<Vec<Used>, Error> {
    Ok(used(&book.mounts(tenant).await?, tenant))
}

/// Như [`in_use`], từ quy ước đã đọc.
pub(crate) fn used(mounts: &Mounts, tenant: &TenantContext) -> Vec<Used> {
    let Some((base, sites)) = mounts.websites().split_first() else { return Vec::new() };
    let base = &base.address.prefixes;
    let root = addresses::tenant_unit(tenant);
    let mut used: Vec<Used> =
        PREFIXED.into_iter().map(|scope| (root, scope, base.of(scope).to_owned())).collect();
    for site in sites {
        for scope in PREFIXED {
            // Theo tiền tố của khách thì dòng ở nút gốc đã đủ: website thấy nút gốc.
            let prefix = site.address.prefixes.of(scope);
            let row = (site.org.unwrap_or(root), scope, prefix.to_owned());
            if prefix != base.of(scope) && !used.contains(&row) {
                used.push(row);
            }
        }
    }
    // Thứ tự ghi cố định: hai lần ghi cùng lúc không chờ chéo nhau trên unique index.
    used.sort_unstable();
    used
}

/// Ghi các tiền tố `used` chưa có. Gọi SAU mọi khoá khác của transaction.
pub(crate) async fn remember(
    transaction: &TenantTx,
    tenant: &TenantContext,
    used: &[Used],
) -> Result<(), Error> {
    let known: Vec<(Uuid, String, String)> = transaction
        .find::<UsedPrefix>()
        .filter(UsedPrefix::ORG_ID.is_in(used.iter().map(|(org, ..)| *org)))
        .select((UsedPrefix::ORG_ID, UsedPrefix::SCOPE, UsedPrefix::PREFIX))
        .all()
        .await?;
    let mut gone: Vec<Uuid> = Vec::new();
    for (org, scope, prefix) in used {
        if gone.contains(org) || known.iter().any(|(o, s, p)| o == org && s == scope && p == prefix)
        {
            continue;
        }
        // Cài đặt còn nêu nút đã tách sang khách khác hay đã xoá: website đó không mở được nữa, mà dòng ghi cho nút ấy sẽ trùng với
        // dòng đã đi theo nhánh và chặn việc gộp về. Nút gốc luôn được: khách có thể chưa dựng cây.
        if *org != addresses::tenant_unit(tenant)
            && !OrgTree::contains(transaction, tenant.id(), OrgId::from_uuid(*org)).await?
        {
            gone.push(*org);
            continue;
        }
        let row = UsedPrefix {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: *org,
            scope: (*scope).to_owned(),
            prefix: prefix.clone(),
            created_at: Timestamp::now(),
        };
        // Lệnh khác vừa ghi đúng dòng này: thôi.
        transaction
            .insert(row)
            .on_conflict_do_nothing([
                UsedPrefix::TENANT_ID.key(),
                UsedPrefix::ORG_ID.key(),
                UsedPrefix::SCOPE.key(),
                UsedPrefix::PREFIX.key(),
            ])
            .exec()
            .await?;
    }
    Ok(())
}

/// Các tiền tố đã dùng ở `units`, mới trước; một câu theo unique index.
pub(crate) async fn of_units(
    read: &TenantRead<'_>,
    units: Vec<Uuid>,
) -> Result<Vec<UsedPrefix>, Error> {
    read.find::<UsedPrefix>()
        .filter(UsedPrefix::ORG_ID.is_in(units))
        .order_desc(UsedPrefix::ID)
        .limit(READ_MAX)
        .all()
        .await
}

/// Mọi địa chỉ đầy đủ mà `path` của phạm vi `scope` từng có, theo các dòng `rows`.
pub(crate) fn former(rows: &[UsedPrefix], scope: &str, path: &str) -> Vec<String> {
    let own = rows.iter().filter(|row| row.scope == scope);
    own.map(|row| format!("{}{path}", row.prefix)).collect()
}

/// Mọi dòng của khách, trong transaction (kiểm địa chỉ của mục đang bị ẩn, `restrictions_hold.rs`).
pub(crate) async fn all(transaction: &TenantTx) -> Result<Vec<UsedPrefix>, Error> {
    transaction.find::<UsedPrefix>().filter(Cond::all()).all().await
}

/// Nghe [`SETTING_CHANGED`]: ghi tiền tố vừa đặt.
pub(crate) struct PrefixHistory(pub AddressBook);

#[autoxide_kernel::async_trait]
impl EventHandler for PrefixHistory {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let changed: SettingChanged =
            serde_json::from_value(event.payload.clone()).map_err(Error::internal)?;
        let ours = addresses::tenant_settings().iter().any(|own| own.name() == changed.name);
        if !ours && changed.name != TENANT_SITES.name() {
            return Ok(());
        }
        let used = in_use(&self.0, &event.tenant).await?;
        let transaction = event.tenant.db().begin_write().await?;
        remember(&transaction, &event.tenant, &used).await?;
        transaction.commit().await
    }
}
