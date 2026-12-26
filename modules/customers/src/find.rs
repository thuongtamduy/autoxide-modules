//! Ô tìm kiếm chung của core (`GET /api/v1/kernel/find`): khách theo ĐÚNG một email hay một số điện thoại gõ trọn vẹn.
//!
//! Không tìm theo tên: ô chung hỏi mọi module mỗi lần gõ, nên gõ một cái tên để tìm bài viết cũng thành đọc dữ liệu của người mang tên đó. Gõ trọn một email
//! hay một số thì rõ là đang tìm người ấy; lần đọc được ghi nhật ký như ở danh sách. Tìm theo tên thì vào màn khách hàng.

use autoxide_kernel::access::Permission;
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::find::{FinderSource, Found, SearchQuery};
use autoxide_kernel::privacy::SensitiveReads;
use autoxide_kernel::tenancy::CallerScope;
use uuid::Uuid;

use crate::entity::Customer;
use crate::permissions::CUSTOMERS_READ;
use crate::text::{self, Exact};

pub(crate) struct Customers(pub(crate) SensitiveReads);

#[autoxide_kernel::async_trait]
impl FinderSource for Customers {
    fn kind(&self) -> &'static str {
        "customers.customer"
    }

    fn permission(&self) -> Permission {
        CUSTOMERS_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        let same = match text::exact(&query.text) {
            Some(Exact::Email(email)) => Customer::EMAIL.eq(Some(email)),
            Some(Exact::Phone(phone)) => Customer::PHONE.eq(Some(phone)),
            None => return Ok(Vec::new()),
        };
        let no_owner: Option<Col<Customer, Uuid>> = None;
        let read = scope.tenant().db().read();
        let find = read.find::<Customer>().filter(scope.filter(Customer::ORG_ID, no_owner)?);
        let find = find.filter(same).order_desc(Customer::ID).limit(u64::from(query.limit));
        let rows = find.all().await?;
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        let (tenant, principal) = (scope.tenant(), scope.principal());
        self.0.record(tenant, principal, "customers", self.kind(), &ids, &["name"]).await?;
        let shown =
            rows.into_iter().map(|row| Found::new(row.id, row.name).screen("customers.customers"));
        Ok(shown.collect())
    }
}
