//! Gỡ tài khoản khỏi một hồ sơ. Một người có hai hồ sơ, mỗi hồ sơ một tài khoản, khi: khách thuê vừa tách mà tài khoản ở lại khách cũ; họ lập tài khoản mới;
//! hay hai khách thuê sắp gộp cùng có hồ sơ của một tài khoản. Gỡ tài khoản không còn dùng rồi gộp thì không mất điểm, đơn hay địa chỉ nào.
//!
//! Module không biết tài khoản nào còn ở khách thuê này (core chưa có chỗ hỏi), nên người gỡ phải tự biết; quyền riêng, và agent phải chờ duyệt.

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::contacts::{self, SelfTyped};
use crate::entity::Customer;
use crate::permissions::ACCOUNTS_DETACH;
use crate::service::{CustomerService, lock_for_write};
use crate::text::next_version;

impl CustomerService {
    /// Hồ sơ còn nguyên, chỉ không của tài khoản nào nữa. Email, số điện thoại chủ tài khoản đã tự gõ vẫn là lời tự khai: hồ sơ nhớ điều đó.
    pub(crate) async fn detach_account(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let attempt = || async {
            let transaction = tenant.db().begin_write().await?;
            let customer =
                lock_for_write(&transaction, principal, &ACCOUNTS_DETACH, id, expected).await?;
            if customer.user_id.is_none() {
                return Err(Error::conflict(
                    "customers.no_account",
                    "No account signs in to this customer, so there is none to detach.",
                ));
            }
            let one = std::slice::from_ref(&customer);
            let typed = contacts::doubted(&transaction, one).await?.remove(&id);
            let typed = typed.unwrap_or(SelfTyped::YES);
            transaction
                .update::<Customer>()
                .set(Customer::USER_ID, None)
                .set(Customer::HAD_ACCOUNT, true)
                .set(Customer::EMAIL_UNCHECKED, typed.email)
                .set(Customer::PHONE_UNCHECKED, typed.phone)
                .set(Customer::UPDATED_AT, next_version(customer.updated_at))
                .set(Customer::PROFILE_UPDATED_AT, next_version(customer.profile_updated_at))
                .filter(Customer::ID.eq(id))
                .exec()
                .await?;
            let (actor, fields) = (Actor::from(principal), vec!["account".to_owned()]);
            self.record_updated(&transaction, tenant, actor, &customer, fields).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await
    }
}
