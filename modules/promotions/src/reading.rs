//! Đọc lượt dùng, số liệu của một chương trình, và chương trình nào áp dụng ở một nút.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _, count};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use modules_common::scope;
use uuid::Uuid;

use crate::entity::{Code, Program, Switch, Use, status, use_status};
use crate::offers::load::switched_off;
use crate::permissions::PROMOTIONS_READ;
use crate::service::PromotionService;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UseFilter {
    pub program_id: Option<Uuid>,
    pub code_id: Option<Uuid>,
    /// Nút bán.
    pub org_id: Option<Uuid>,
    pub status: Option<String>,
    pub from: Option<Timestamp>,
    pub to: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Report {
    pub program: Program,
    pub held: i64,
    pub used: i64,
    pub released: i64,
    pub orders_total: i64,
    pub codes: i64,
    pub codes_used: i64,
}

impl PromotionService {
    /// Lượt dùng của các chương trình người gọi đọc được.
    pub(crate) async fn list_uses(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &UseFilter,
        page: &PageRequest,
    ) -> Result<Page<Use>, Error> {
        let no_owner: Option<Col<Program, Uuid>> = None;
        let allowed = principal.scope(&PROMOTIONS_READ, Program::ORG_ID, no_owner)?;
        let read = tenant.db().read_latest();
        let programs = read.sub(Program::ID).filter(allowed);
        let mut find = read.find::<Use>().filter(Use::PROGRAM_ID.in_sub(programs));
        if let Some(program) = filter.program_id {
            find = find.filter(Use::PROGRAM_ID.eq(program));
        }
        if let Some(code) = filter.code_id {
            find = find.filter(Use::CODE_ID.eq(Some(code)));
        }
        if let Some(org) = filter.org_id {
            find = find.filter(Use::UNIT_ID.eq(org));
        }
        if let Some(status) = &filter.status {
            find = find.filter(Use::STATUS.eq(status.clone()));
        }
        if let Some(from) = filter.from {
            find = find.filter(Use::CREATED_AT.gte(from));
        }
        if let Some(to) = filter.to {
            find = find.filter(Use::CREATED_AT.lt(to));
        }
        find.page(Use::ID, page).await
    }

    pub(crate) async fn report(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Report, Error> {
        let program = self.get_program(tenant, principal, id).await?;
        let read = tenant.db().read_latest();
        let find = read.find::<Use>().filter(Use::PROGRAM_ID.eq(id));
        let rows = find.select((Use::STATUS, count::<Use>())).group_by(Use::STATUS).all().await?;
        let of = |status: &str| rows.iter().find(|(own, _)| own == status).map_or(0, |(_, n)| *n);
        let codes = || read.find::<Code>().filter(Code::PROGRAM_ID.eq(id));
        Ok(Report {
            held: of(use_status::HELD),
            used: of(use_status::USED),
            released: of(use_status::RELEASED),
            orders_total: self.revenue_of(tenant, id).await?,
            codes: codes().count().await?,
            codes_used: codes().filter(Code::USED_COUNT.gt(0)).count().await?,
            program,
        })
    }

    /// Chương trình đang bật và chưa hết hạn với tới nút `org`, kể cả của các nút trên, và nó có đang tắt ở đây không. Chỉ cần quyền đọc ở `org`: đây là thứ người mua của họ đang thấy, và họ
    /// phải biết ID để tắt nó ở cửa hàng mình.
    pub(crate) async fn unit_programs(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
        page: &PageRequest,
    ) -> Result<Page<(Program, bool)>, Error> {
        let read = tenant.db().read_latest();
        principal.require_at(&read, &PROMOTIONS_READ, scope::target(org)).await?;
        let chain = scope::chain(&read, tenant, org).await?;
        let find = read.find::<Program>().filter(Program::STATUS.eq(status::ACTIVE.to_owned()));
        let find = find.filter(Program::ORG_ID.is_in(chain.iter().copied()));
        let find = find.filter(Program::ENDS_AT.gt(Timestamp::now()));
        let page = find.page(Program::ID, page).await?;
        let off = switched_off(&read, &chain, page.data.iter().map(|one| one.id)).await?;
        Ok(page.map(|program| {
            let on = !off.contains(&program.id);
            (program, on)
        }))
    }

    /// Các nút đã tự bật hay tắt chương trình `id`, chỉ những nút người gọi đọc được.
    pub(crate) async fn list_switches(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Switch>, Error> {
        self.get_program(tenant, principal, id).await?;
        let no_owner: Option<Col<Switch, Uuid>> = None;
        let allowed = principal.scope(&PROMOTIONS_READ, Switch::UNIT_ID, no_owner)?;
        let read = tenant.db().read_latest();
        let find = read.find::<Switch>().filter(Switch::PROGRAM_ID.eq(id)).filter(allowed);
        find.page(Switch::ID, page).await
    }
}
