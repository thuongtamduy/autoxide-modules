//! Đưa nhiều khách vào, ra khỏi một nhóm hay một nhãn trong một lệnh: phần chung là đọc danh sách ID, khoá khách và kiểm quyền từng người.

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::entity::Customer;
use crate::permissions::GROUPS_MANAGE;
use crate::scope;
use crate::service::not_found;
use crate::text::{finish, next_version};

/// Số khách tối đa mỗi chiều của một lệnh.
pub(crate) const MEMBERS_MAX: usize = 500;
/// Báo tối đa chừng này lỗi một lệnh.
const ERRORS_MAX: usize = 100;

/// Ai vào, ai ra.
#[derive(Debug, Clone, Default)]
pub(crate) struct MemberChanges {
    pub add: Vec<Uuid>,
    pub remove: Vec<Uuid>,
}

impl MemberChanges {
    pub(crate) fn check(&self) -> Result<(), Error> {
        let mut problems = Vec::new();
        for (field, ids) in [("add", &self.add), ("remove", &self.remove)] {
            if ids.len() > MEMBERS_MAX {
                problems.push(
                    FieldError::new(field, "length", "must hold at most {max} customers")
                        .with_param("max", MEMBERS_MAX),
                );
            }
        }
        let added: BTreeSet<&Uuid> = self.add.iter().collect();
        if self.remove.iter().any(|id| added.contains(id)) {
            problems.push(FieldError::new(
                "remove",
                "exclusive",
                "names a customer that `add` names too",
            ));
        }
        finish(problems)
    }

    /// Khoá mọi khách được nêu, theo ID, và kiểm người gọi quản lý nhóm ở nút của từng người. Người ở nút không nằm dưới `owner` (nút của nhóm hay
    /// nhãn) thì không vào được. Không thấy ai đó thì cả lệnh bị từ chối, nêu đúng vị trí.
    pub(crate) async fn lock(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        owner: Uuid,
    ) -> Result<HashMap<Uuid, Customer>, Error> {
        let ids: BTreeSet<Uuid> = self.add.iter().chain(&self.remove).copied().collect();
        let rows = transaction
            .find::<Customer>()
            .filter(Customer::ID.is_in(ids))
            .for_update()
            .order_asc(Customer::ID)
            .all()
            .await?;
        // Mỗi nút kiểm một lần, không theo số khách.
        let mut units: HashMap<Uuid, (bool, bool)> = HashMap::new();
        for org in rows.iter().map(|row| row.org_id).collect::<BTreeSet<Uuid>>() {
            let hidden = || not_found(org);
            let allowed = scope::write(principal, transaction, &GROUPS_MANAGE, org, hidden).await;
            let seen = match allowed {
                Ok(()) => true,
                Err(error) if error.code() == "customers.customer_not_found" => false,
                Err(error) => return Err(error),
            };
            let below = scope::chain(transaction, tenant, org).await?.contains(&owner);
            units.insert(org, (seen, below));
        }
        let found: HashMap<Uuid, Customer> = rows.into_iter().map(|row| (row.id, row)).collect();
        let mut problems = Vec::new();
        for (field, ids) in [("add", &self.add), ("remove", &self.remove)] {
            for (at, id) in ids.iter().enumerate() {
                if problems.len() >= ERRORS_MAX {
                    break;
                }
                let place = format!("{field}[{at}]");
                let unit = found.get(id).and_then(|customer| units.get(&customer.org_id));
                match unit {
                    None | Some((false, _)) => problems.push(FieldError::new(
                        place,
                        "not_found",
                        "is not a customer you can see",
                    )),
                    Some((true, false)) if field == "add" => problems.push(FieldError::new(
                        place,
                        "unit",
                        "is a customer of a unit that is not under the unit of this group or label",
                    )),
                    Some(_) => {}
                }
            }
        }
        finish(problems)?;
        Ok(found)
    }
}

/// Phiên bản mới, lớn hơn phiên bản đang có của mọi khách trong `customers`.
pub(crate) fn version_after<'a>(customers: impl Iterator<Item = &'a Customer>) -> Timestamp {
    let versions = customers.map(|customer| next_version(customer.updated_at));
    versions.max().unwrap_or_else(Timestamp::now)
}
