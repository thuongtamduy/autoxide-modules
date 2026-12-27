//! Bật, dừng, đóng một chương trình, và bật tắt nó cho riêng một nút.
//!
//! Dừng trước hạn đã công bố là điều luật chỉ cho trong vài trường hợp (`law::Duties::early_stop`). Module không cản người bấm, vì đặt nhầm giá thì phải dừng được ngay, nhưng bắt nêu lý do
//! và giữ lại lý do đó.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::Timestamp;
use modules_common::scope;
use uuid::Uuid;

use super::is_live;
use super::service::save;
use crate::entity::{Program, Switch, status};
use crate::errors::{program_finished, program_not_found};
use crate::events::{
    ProgramActivated, ProgramEnded, ProgramPaused, ProgramSnapshot, UnitSwitched, program_subject,
};
use crate::permissions::PROMOTIONS_PUBLISH;
use crate::service::{PromotionService, UNIT, lock_program, next_version, unchanged};
use crate::text;

/// Số chương trình đang bật nhiều nhất của một nút: mỗi lần tính một giỏ phải xét hết chúng.
const ACTIVE_MAX: i64 = 200;

/// Vì sao dừng trước hạn. Ba lý do đầu là của luật.
pub(crate) const STOP_REASONS: &[&str] =
    &["force_majeure", "announced_quantity_used_up", "ordered_by_authority", "mistake", "other"];

fn reason_for(program: &Program, reason: Option<&str>) -> Result<Option<String>, Error> {
    let mut problems = Vec::new();
    let known = reason.map(|raw| text::choice("reason", raw, STOP_REASONS, &mut problems));
    if known.is_none() && is_live(program, Timestamp::now()) {
        problems.push(FieldError::new(
            "reason",
            "required",
            "is required while the promotion runs: the law allows an early stop only for some reasons",
        ));
    }
    text::finish(problems)?;
    Ok(known)
}

impl PromotionService {
    /// Bật. Từ lúc này nó áp dụng khi tới giờ bắt đầu; mọi điều chặn ở `findings` phải hết.
    pub(crate) async fn activate(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<Program, Error> {
        for _ in 0..3 {
            let seen = self.get_program(tenant, principal, id).await?;
            let read = tenant.db().read_latest();
            let (permission, target) = (&PROMOTIONS_PUBLISH, scope::target(seen.org_id));
            principal.require_at(&read, permission, target).await?;
            unchanged(expected, seen.updated_at)?;
            match seen.status.as_str() {
                status::DRAFT | status::PAUSED => {}
                status::ACTIVE => return Ok(seen),
                _ => return Err(program_finished()),
            }
            let found = self.findings(tenant, &seen).await?;
            let blocking: Vec<_> = found.into_iter().filter(|one| one.blocks).collect();
            if !blocking.is_empty() {
                let error = Error::conflict(
                    "promotions.not_ready",
                    "This promotion cannot be turned on yet; `errors` says what is missing, and its check says on what legal basis.",
                );
                let problems = blocking.into_iter().map(|one| one.problem);
                return Err(problems.fold(error, Error::with_field));
            }
            // Hỏi `catalog` xong mới ghi; chương trình vừa đổi trong lúc đó thì xét lại từ đầu.
            if let Some(row) = self.write_active(tenant, principal, &seen).await? {
                return Ok(row);
            }
        }
        Err(autoxide_kernel::version::changed())
    }

    async fn write_active(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        seen: &Program,
    ) -> Result<Option<Program>, Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            // Hai lệnh bật cùng lúc không được cùng thấy còn một chỗ.
            transaction.lock_key(&format!("promotions.active:{}", seen.org_id)).await?;
            let before = lock_program(&transaction, seen.id).await?;
            let (permission, org) = (&PROMOTIONS_PUBLISH, before.org_id);
            UNIT.require_write_at(principal, &transaction, permission, org, program_not_found)
                .await?;
            if before.updated_at != seen.updated_at {
                return Ok(None);
            }
            let now = Timestamp::now();
            let find = transaction.find::<Program>().filter(Program::ORG_ID.eq(org));
            let find = find.filter(Program::STATUS.eq(status::ACTIVE.to_owned()));
            if find.filter(Program::ENDS_AT.gt(now)).count().await? >= ACTIVE_MAX {
                return Err(Error::conflict(
                    "promotions.too_many_active",
                    "One unit has at most {max} promotions turned on at once. End one first.",
                )
                .with_param("max", ACTIVE_MAX));
            }
            let after = Program {
                status: status::ACTIVE.to_owned(),
                activated_at: before.activated_at.or(Some(now)),
                stop_reason: None,
                updated_at: next_version(before.updated_at),
                ..before.clone()
            };
            save(&transaction, &after).await?;
            let change = Change::updated(ProgramSnapshot::of(&before), ProgramSnapshot::of(&after));
            let (actor, subject) = (Actor::from(principal), program_subject(before.id));
            let event = ProgramActivated(change);
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
            transaction.commit().await?;
            Ok(Some(after))
        };
        tenant.db().write_with_retry(work).await
    }

    /// Dừng tạm (`forever = false`), hay đóng hẳn. Đơn đã đặt không đổi gì. Đã ở đúng trạng thái đó rồi thì không làm gì.
    pub(crate) async fn stop(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        forever: bool,
        reason: Option<&str>,
        expected: Option<Timestamp>,
    ) -> Result<Program, Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_program(&transaction, id).await?;
            let (permission, org) = (&PROMOTIONS_PUBLISH, before.org_id);
            UNIT.require_write_at(principal, &transaction, permission, org, program_not_found)
                .await?;
            let to = if forever { status::ENDED } else { status::PAUSED };
            if before.status == to {
                return Ok(before);
            }
            unchanged(expected, before.updated_at)?;
            match before.status.as_str() {
                status::ENDED => return Err(program_finished()),
                status::DRAFT if !forever => {
                    return Err(Error::conflict(
                        "promotions.program_not_active",
                        "This promotion is not turned on.",
                    ));
                }
                _ => {}
            }
            let reason = reason_for(&before, reason)?;
            let after = Program {
                status: to.to_owned(),
                closed_at: forever.then(Timestamp::now),
                stop_reason: reason.or_else(|| before.stop_reason.clone()),
                updated_at: next_version(before.updated_at),
                ..before.clone()
            };
            save(&transaction, &after).await?;
            let change = Change::updated(ProgramSnapshot::of(&before), ProgramSnapshot::of(&after));
            let (actor, subject) = (Actor::from(principal), program_subject(id));
            if forever {
                let event = ProgramEnded(change);
                self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
            } else {
                let event = ProgramPaused(change);
                self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
            }
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Nút `unit` bật hay tắt chương trình cho mình và các nút dưới. Quyền xét ở nút ĐÓ: cửa hàng tự quyết việc của mình, không đụng tới chương trình chung.
    pub(crate) async fn switch_unit(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        unit: Uuid,
        enabled: bool,
        reason: Option<&str>,
    ) -> Result<Switch, Error> {
        // Hỏi quyền trước khi tìm chương trình: người ngoài nút không được biết ID nào có thật.
        let read = tenant.db().read_latest();
        principal.require_at(&read, &PROMOTIONS_PUBLISH, scope::target(unit)).await?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let program = lock_program(&transaction, id).await?;
            let target = scope::target(unit);
            // Người của cửa hàng thường không đọc được chương trình ở nút trên qua danh sách; ở đây họ chỉ cần quyền ở nút của mình và chương trình phải với tới nút đó.
            principal.require_write_at(&transaction, &PROMOTIONS_PUBLISH, target).await?;
            OrgTree::ensure_exists(&transaction, tenant.id(), OrgId::from_uuid(unit)).await?;
            if !scope::chain(&transaction, tenant, unit).await?.contains(&program.org_id) {
                return Err(program_not_found());
            }
            let reason = if enabled { None } else { reason_for(&program, reason)? };
            let find = transaction.find::<Switch>().filter(Switch::PROGRAM_ID.eq(id));
            let known = find.filter(Switch::UNIT_ID.eq(unit)).one().await?;
            if let Some(known) = known.clone().filter(|known| known.enabled == enabled) {
                return Ok(known);
            }
            let row = Switch {
                id: known.as_ref().map_or_else(Uuid::now_v7, |row| row.id),
                tenant_id: TenantKey::new(tenant.id()),
                program_id: id,
                unit_id: unit,
                enabled,
                updated_at: Timestamp::now(),
            };
            if known.is_some() {
                transaction.delete::<Switch>().filter(Switch::ID.eq(row.id)).exec().await?;
            }
            transaction.insert(row.clone()).exec().await?;
            let event = UnitSwitched { program_id: id, org_id: unit, enabled, reason };
            let (actor, subject) = (Actor::from(principal), program_subject(id));
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
            transaction.commit().await?;
            Ok(row)
        };
        tenant.db().write_with_retry(work).await
    }
}
