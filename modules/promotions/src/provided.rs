//! Hợp đồng `api::Promotions` cho module khác.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::api::{MAX_IDS, ProgramInfo, Promotions};
use crate::entity::Program;
use crate::programs::phase;

pub(crate) struct Provided;

#[autoxide_kernel::async_trait]
impl Promotions for Provided {
    async fn programs(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<Vec<ProgramInfo>, Error> {
        if ids.len() > MAX_IDS {
            return Err(Error::internal("too many promotions were asked for at once"));
        }
        let (read, now) = (tenant.db().read_latest(), Timestamp::now());
        let find = read.find::<Program>().filter(Program::ID.is_in(ids.iter().copied()));
        let rows = find.order_asc(Program::ID).all().await?;
        let infos = rows.into_iter().map(|row| ProgramInfo {
            phase: phase(&row, now),
            id: row.id,
            org_id: row.org_id,
            name: row.name,
            title: row.title,
            starts_at: row.starts_at,
            ends_at: row.ends_at,
            uses: row.used_count,
            discount_minor: row.used_minor,
            currency: row.currency,
        });
        Ok(infos.collect())
    }
}
