//! Hồ sơ và sổ địa chỉ của CHÍNH người mua đang đăng nhập. Tìm hồ sơ chỉ bằng ID tài khoản của phiên, không nhận ID khách từ ngoài, nên không có đường nào
//! tới hồ sơ của người khác.
//!
//! - Chỉ phiên đăng nhập của chính họ: API key, AI agent, app, nhân viên nền tảng vào hộ bị từ chối (`modules_common::caller::own_session`).
//! - Email, số điện thoại ở đây do họ TỰ GÕ, chưa ai kiểm. Trùng với khách khác thì vẫn lưu, không báo gì (báo là nói cho người lạ biết ai là khách của
//!   cửa hàng), chỉ đánh dấu nghi trùng cho nhân viên. Cũng không tự nối vào hồ sơ có sẵn cùng email: như vậy là đưa địa chỉ nhà của người khác cho
//!   ai biết email của họ.
//! - Không trả nhóm, nhãn, trạng thái, ghi chú: việc nội bộ của cửa hàng. Phiên bản họ thấy là `profile_updated_at`, đứng yên khi chỉ phần nội bộ đổi.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx, is_unique_violation};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use modules_common::caller::own_session;
use uuid::Uuid;

use crate::addresses::{self, AddressChanges};
use crate::contacts::{self, SelfTyped};
use crate::entity::{Address, Customer, source};
use crate::loyalty::joining::follow_birth_date;
use crate::service::{CustomerService, new_customer, save_profile};
use crate::text::{Profile, ProfileInput, finish};

/// Tài khoản của người đang tự làm; bên gọi khác bị từ chối.
pub(crate) fn account(principal: &Principal) -> Result<Uuid, Error> {
    own_session(principal).ok_or_else(|| {
        Error::forbidden(
            "customers.own_session_required",
            "Only the person themselves can do this, signed in to the website: not an API key, an app, an AI agent or support \
             staff.",
        )
    })
}

impl CustomerService {
    pub(crate) async fn own_profile(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<Customer, Error> {
        let account = account(principal)?;
        // Đọc bản mới nhất: người ta vừa bấm lưu xong là mở lại xem.
        let read = tenant.db().read_latest();
        let own = read.find::<Customer>().filter(Customer::USER_ID.eq(Some(account)));
        own.one().await?.ok_or_else(no_profile)
    }

    /// Sửa hồ sơ của mình; chưa có thì tạo, ở nút `site` (website đang mở) hay nút gốc.
    pub(crate) async fn save_own_profile(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        site: Option<OrgId>,
        input: ProfileInput,
        expected: Option<Timestamp>,
    ) -> Result<Customer, Error> {
        let account = account(principal)?;
        let allowed = self.settings.optional(tenant).await?;
        let attempt = || async {
            let transaction = tenant.db().begin_write().await?;
            let own = transaction.find::<Customer>().filter(Customer::USER_ID.eq(Some(account)));
            let actor = Actor::from(principal);
            let mut problems = Vec::new();
            let saved = match own.for_update().one().await? {
                Some(before) => {
                    if expected.is_some_and(|expected| expected != before.profile_updated_at) {
                        return Err(version::changed());
                    }
                    let was = Profile::of(&before);
                    let profile = was.changed(&input, allowed, "", &mut problems);
                    finish(problems)?;
                    let fields = was.differences(&profile);
                    if fields.is_empty() {
                        return Ok(before);
                    }
                    let status = before.status.clone();
                    let typed = SelfTyped::YES;
                    let machine = before.machine_typed(&profile, false);
                    let (after, _) = save_profile(
                        &transaction,
                        tenant,
                        &before,
                        &profile,
                        status,
                        typed,
                        machine,
                    )
                    .await?;
                    if before.birth_date != after.birth_date {
                        follow_birth_date(&transaction, after.id, after.birth_date, false).await?;
                    }
                    self.record_updated(&transaction, tenant, actor, &after, fields).await?;
                    after
                }
                None => {
                    // Có phiên bản mà không có hồ sơ: hồ sơ họ đọc đã bị xoá hay gộp.
                    if expected.is_some() {
                        return Err(version::changed());
                    }
                    let profile = Profile::default().changed(&input, allowed, "", &mut problems);
                    finish(problems)?;
                    let made = self.create_own(&transaction, tenant, site, account, &profile);
                    let made = made.await?;
                    self.record_created(&transaction, tenant, actor, &made).await?;
                    made
                }
            };
            transaction.commit().await?;
            Ok(saved)
        };
        match tenant.db().write_with_retry(attempt).await {
            // Hai lần lưu đầu tiên cùng lúc: bên kia vừa tạo hồ sơ, nay thành lệnh sửa.
            Err(error) if is_unique_violation(&error) => {
                tenant.db().write_with_retry(attempt).await
            }
            other => other,
        }
    }

    async fn create_own(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        site: Option<OrgId>,
        account: Uuid,
        profile: &Profile,
    ) -> Result<Customer, Error> {
        let org = site.unwrap_or_else(|| autoxide_kernel::tenancy::root_of(tenant.id()));
        // Website của nút đang khoá không nhận khách mới. Sửa hồ sơ đã có thì luôn được: đó là quyền của người có dữ liệu.
        OrgTree::ensure_writable(transaction, tenant.id(), org).await?;
        let mut customer = new_customer(tenant, org.as_uuid(), profile, source::SELF, true);
        customer.user_id = Some(account);
        // Dòng khách trước, để khoá duy nhất theo tài khoản chặn lần lưu thứ hai trước khi nó chạm email.
        transaction.insert(customer.clone()).exec().await?;
        let (email, phone) = (profile.email.as_ref(), profile.phone.as_ref());
        let taken =
            contacts::hold(transaction, tenant, customer.id, email, phone, SelfTyped::YES).await?;
        if !taken.is_empty() {
            customer.duplicate_since = Some(customer.created_at);
            transaction
                .update::<Customer>()
                .set(Customer::DUPLICATE_SINCE, customer.duplicate_since)
                .filter(Customer::ID.eq(customer.id))
                .exec()
                .await?;
        }
        Ok(customer)
    }

    pub(crate) async fn own_addresses(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<Address>, Error> {
        let customer = self.own_profile(tenant, principal).await?;
        let read = tenant.db().read_latest();
        let own = read.find::<Address>().filter(Address::CUSTOMER_ID.eq(customer.id));
        own.page(Address::ID, page).await
    }

    pub(crate) async fn own_address(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Address, Error> {
        let customer = self.own_profile(tenant, principal).await?;
        let read = tenant.db().read_latest();
        let own = read.find::<Address>().filter(Address::CUSTOMER_ID.eq(customer.id));
        own.filter(Address::ID.eq(id)).one().await?.ok_or_else(|| addresses::not_found(id))
    }

    pub(crate) async fn add_own_address(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: AddressChanges,
    ) -> Result<Address, Error> {
        let account = account(principal)?;
        let checked = self.check_address(input, true).await?;
        let attempt = || async {
            let transaction = tenant.db().begin_write().await?;
            let customer = lock_own(&transaction, account).await?;
            let made = addresses::add(&transaction, tenant, &customer, &checked).await?;
            self.record_addresses(&transaction, tenant, principal, &customer).await?;
            transaction.commit().await?;
            Ok(made)
        };
        tenant.db().write_with_retry(attempt).await
    }

    pub(crate) async fn update_own_address(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: AddressChanges,
        expected: Option<Timestamp>,
    ) -> Result<Address, Error> {
        let account = account(principal)?;
        let checked = self.check_address(input, false).await?;
        let attempt = || async {
            let transaction = tenant.db().begin_write().await?;
            let customer = lock_own(&transaction, account).await?;
            let (changed, differs) =
                addresses::change(&transaction, &customer, id, &checked, expected).await?;
            if differs {
                self.record_addresses(&transaction, tenant, principal, &customer).await?;
            }
            transaction.commit().await?;
            Ok(changed)
        };
        tenant.db().write_with_retry(attempt).await
    }

    pub(crate) async fn delete_own_address(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let account = account(principal)?;
        let attempt = || async {
            let transaction = tenant.db().begin_write().await?;
            let customer = lock_own(&transaction, account).await?;
            addresses::remove(&transaction, &customer, id, expected).await?;
            self.record_addresses(&transaction, tenant, principal, &customer).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await
    }
}

async fn lock_own(transaction: &TenantTx, account: Uuid) -> Result<Customer, Error> {
    let own = transaction.find::<Customer>().filter(Customer::USER_ID.eq(Some(account)));
    own.for_update().one().await?.ok_or_else(no_profile)
}

pub(crate) fn no_profile() -> Error {
    Error::not_found(
        "customers.profile_not_found",
        "You have no customer profile here yet: save your profile first.",
    )
}
