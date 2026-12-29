//! Đọc, soạn, sửa, xoá chương trình. Bật, tắt ở `running.rs`; phần pháp lý ở `legal.rs`.

use std::collections::BTreeSet;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::search::{TextSearch, word_key};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::Timestamp;
use modules_common::scope;
use uuid::Uuid;

use super::input::{Checked, ProgramInput, check};
use super::{Target, from_json, to_json};
use crate::entity::{Batch, Code, Program, Switch, status};
use crate::errors::{program_finished, program_not_found, program_running};
use crate::events::{
    ProgramCreated, ProgramDeleted, ProgramSnapshot, ProgramUpdated, program_subject,
};
use crate::law::NO_EXEMPTION;
use crate::permissions::{PROMOTIONS_READ, PROMOTIONS_WRITE};
use crate::service::{Maker, PromotionService, UNIT, lock_program, next_version, unchanged};
use crate::text;

pub(crate) const SEARCH: TextSearch<Program> = TextSearch::new(Program::SEARCH_TEXT, Program::ID);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ProgramFilter {
    pub org_id: Option<Uuid>,
    pub status: Option<String>,
    /// Có chạy lúc nào đó trong khoảng này.
    pub from: Option<Timestamp>,
    pub to: Option<Timestamp>,
    pub q: Option<String>,
}

/// Các cột do người soạn đặt.
fn fill(row: Program, input: &ProgramInput, checked: &Checked) -> Result<Program, Error> {
    let benefit = &input.benefit;
    Ok(Program {
        name: input.name.clone(),
        title: input.title.clone(),
        title_en: input.title_en.clone(),
        terms: input.terms.clone(),
        terms_en: input.terms_en.clone(),
        kind: benefit.kind.clone(),
        percent: checked.percent,
        amount_minor: benefit.amount_minor,
        cap_minor: benefit.cap_minor,
        buy_quantity: benefit.buy_quantity,
        get_quantity: benefit.get_quantity,
        max_sets: benefit.max_sets,
        count_by: benefit.count_by.clone(),
        tiers: to_json(&checked.tiers)?,
        include: to_json(&input.include)?,
        exclude: to_json(&input.exclude)?,
        gifts: to_json(&input.gifts)?,
        group_ids: to_json(&input.group_ids)?,
        first_order: input.first_order,
        min_amount_minor: input.min_amount_minor,
        min_quantity: input.min_quantity,
        with_price_lists: input.with_price_lists,
        trigger: input.trigger.clone(),
        listed: input.listed,
        priority: input.priority,
        exclusive: input.exclusive,
        exclusion_group: input.exclusion_group.clone(),
        starts_at: input.starts_at,
        ends_at: input.ends_at,
        max_uses: input.max_uses,
        max_uses_per_buyer: input.max_uses_per_buyer,
        budget_minor: input.budget_minor,
        search_text: word_key(&format!("{} {}", input.name, input.title)),
        ..row
    })
}

/// Mọi thứ chương trình đang nhắm tới.
pub(crate) fn targets_of(program: &Program) -> Result<BTreeSet<Target>, Error> {
    let mut all = BTreeSet::new();
    for raw in [&program.include, &program.exclude, &program.gifts] {
        all.extend(from_json::<Vec<Target>>(raw)?);
    }
    Ok(all)
}

/// Ghi mọi cột đổi được sau khi lập, trừ hai cột đếm lượt (`uses.rs` là chỗ duy nhất đổi chúng). Một chỗ duy nhất, nên không lệnh nào quên một cột.
pub(crate) async fn save(transaction: &TenantTx, after: &Program) -> Result<(), Error> {
    let update = transaction.update::<Program>();
    let update = update
        .set(Program::NAME, after.name.clone())
        .set(Program::TITLE, after.title.clone())
        .set(Program::TITLE_EN, after.title_en.clone())
        .set(Program::TERMS, after.terms.clone())
        .set(Program::TERMS_EN, after.terms_en.clone())
        .set(Program::KIND, after.kind.clone())
        .set(Program::PERCENT, after.percent)
        .set(Program::AMOUNT_MINOR, after.amount_minor)
        .set(Program::CAP_MINOR, after.cap_minor)
        .set(Program::BUY_QUANTITY, after.buy_quantity)
        .set(Program::GET_QUANTITY, after.get_quantity)
        .set(Program::MAX_SETS, after.max_sets)
        .set(Program::COUNT_BY, after.count_by.clone())
        .set(Program::TIERS, after.tiers.clone())
        .set(Program::INCLUDE, after.include.clone())
        .set(Program::EXCLUDE, after.exclude.clone())
        .set(Program::GIFTS, after.gifts.clone())
        .set(Program::GROUP_IDS, after.group_ids.clone())
        .set(Program::FIRST_ORDER, after.first_order)
        .set(Program::MIN_AMOUNT_MINOR, after.min_amount_minor)
        .set(Program::MIN_QUANTITY, after.min_quantity)
        .set(Program::WITH_PRICE_LISTS, after.with_price_lists)
        .set(Program::TRIGGER, after.trigger.clone())
        .set(Program::LISTED, after.listed)
        .set(Program::PRIORITY, after.priority)
        .set(Program::EXCLUSIVE, after.exclusive)
        .set(Program::EXCLUSION_GROUP, after.exclusion_group.clone())
        .set(Program::STARTS_AT, after.starts_at)
        .set(Program::ENDS_AT, after.ends_at)
        .set(Program::MAX_USES, after.max_uses)
        .set(Program::MAX_USES_PER_BUYER, after.max_uses_per_buyer)
        .set(Program::BUDGET_MINOR, after.budget_minor)
        .set(Program::STATUS, after.status.clone())
        .set(Program::ACTIVATED_AT, after.activated_at)
        .set(Program::CLOSED_AT, after.closed_at)
        .set(Program::EXEMPTION, after.exemption.clone())
        .set(Program::EXEMPTION_REFERENCE, after.exemption_reference.clone())
        .set(Program::COST_COMPARED, after.cost_compared)
        .set(Program::NOTIFIED_ON, after.notified_on)
        .set(Program::NOTICE_REFERENCE, after.notice_reference.clone())
        .set(Program::STOP_REASON, after.stop_reason.clone())
        .set(Program::TOLD, after.told)
        .set(Program::SEARCH_TEXT, after.search_text.clone())
        .set(Program::UPDATED_AT, after.updated_at);
    update.filter(Program::ID.eq(after.id)).exec().await.map(drop)
}

/// Nháp và đang dừng thì sửa được.
fn can_change(program: &Program) -> Result<(), Error> {
    match program.status.as_str() {
        status::DRAFT | status::PAUSED => Ok(()),
        status::ENDED => Err(program_finished()),
        _ => Err(program_running()),
    }
}

impl PromotionService {
    pub(crate) async fn list_programs(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &ProgramFilter,
        page: &PageRequest,
    ) -> Result<Page<Program>, Error> {
        let status = text::filter("status", filter.status.clone(), status::ALL)?;
        let no_owner: Option<Col<Program, Uuid>> = None;
        let allowed = principal.scope(&PROMOTIONS_READ, Program::ORG_ID, no_owner)?;
        let read = tenant.db().read();
        let mut find = read.find::<Program>().filter(allowed);
        if let Some(org) = filter.org_id {
            find = find.filter(Program::ORG_ID.eq(org));
        }
        if let Some(status) = status {
            find = find.filter(Program::STATUS.eq(status));
        }
        if let Some(from) = filter.from {
            find = find.filter(Program::ENDS_AT.gt(from));
        }
        if let Some(to) = filter.to {
            find = find.filter(Program::STARTS_AT.lt(to));
        }
        SEARCH.page(find, filter.q.as_deref(), page).await
    }

    /// Chương trình `id` mà người gọi được xem.
    pub(crate) async fn get_program(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Program, Error> {
        let read = tenant.db().read_latest();
        let row = read.find::<Program>().filter(Program::ID.eq(id)).one().await?;
        let row = row.ok_or_else(program_not_found)?;
        scope::read(principal, &read, &PROMOTIONS_READ, row.org_id, program_not_found).await?;
        Ok(row)
    }

    pub(crate) async fn create_program(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        input: ProgramInput,
    ) -> Result<Program, Error> {
        let read = tenant.db().read_latest();
        let org = match org {
            Some(org) => org,
            None => principal.default_unit(&read, &PROMOTIONS_WRITE).await?.as_uuid(),
        };
        principal.require_at(&read, &PROMOTIONS_WRITE, scope::target(org)).await?;
        let (input, checked) = check(input)?;
        self.check_targets(tenant, principal, org, &input, None).await?;
        let currency = self.catalog.currency(tenant).await?;
        let maker = Maker::of(principal);
        let now = Timestamp::now();
        let empty = Program {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            name: String::new(),
            title: String::new(),
            title_en: None,
            terms: None,
            terms_en: None,
            kind: String::new(),
            percent: None,
            amount_minor: None,
            cap_minor: None,
            buy_quantity: None,
            get_quantity: None,
            max_sets: None,
            count_by: None,
            tiers: String::new(),
            currency: currency.code().to_owned(),
            include: String::new(),
            exclude: String::new(),
            gifts: String::new(),
            group_ids: String::new(),
            first_order: false,
            min_amount_minor: 0,
            min_quantity: 0,
            with_price_lists: false,
            trigger: String::new(),
            listed: false,
            priority: 0,
            exclusive: false,
            exclusion_group: None,
            starts_at: now,
            ends_at: now,
            max_uses: None,
            max_uses_per_buyer: None,
            budget_minor: None,
            used_count: 0,
            used_minor: 0,
            status: status::DRAFT.to_owned(),
            activated_at: None,
            closed_at: None,
            exemption: NO_EXEMPTION.to_owned(),
            exemption_reference: None,
            cost_compared: false,
            notified_on: None,
            notice_reference: None,
            stop_reason: None,
            told: 0,
            search_text: String::new(),
            created_by: maker.id,
            created_by_kind: maker.kind,
            created_at: now,
            updated_at: now,
        };
        let row = &fill(empty, &input, &checked)?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            principal.require_write_at(&transaction, &PROMOTIONS_WRITE, scope::target(org)).await?;
            OrgTree::ensure_exists(&transaction, tenant.id(), OrgId::from_uuid(org)).await?;
            transaction.insert(row.clone()).exec().await?;
            let event = ProgramCreated(Change::created(ProgramSnapshot::of(row)));
            let (actor, subject) = (Actor::from(principal), program_subject(row.id));
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await?;
        Ok(row.clone())
    }

    /// Thay trọn nội dung một chương trình đang không chạy. Đơn đã đặt giữ nguyên thứ chúng đã chép.
    pub(crate) async fn update_program(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: ProgramInput,
        expected: Option<Timestamp>,
    ) -> Result<Program, Error> {
        let seen = self.get_program(tenant, principal, id).await?;
        let read = tenant.db().read_latest();
        principal.require_at(&read, &PROMOTIONS_WRITE, scope::target(seen.org_id)).await?;
        let (input, checked) = &check(input)?;
        self.check_targets(tenant, principal, seen.org_id, input, Some(&seen)).await?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_program(&transaction, id).await?;
            self.may_write(&transaction, principal, &before).await?;
            unchanged(expected, before.updated_at)?;
            can_change(&before)?;
            let mut after = fill(before.clone(), input, checked)?;
            // Thông báo đã gửi và lời khai được vượt hạn mức nói về nội dung cũ: "toàn thực phẩm tươi" không còn đúng khi đổi sang bán chảo.
            (after.notified_on, after.notice_reference) = (None, None);
            (after.exemption, after.exemption_reference) = (NO_EXEMPTION.to_owned(), None);
            after.cost_compared = false;
            // Hạn mới thì nhắc lại từ đầu.
            after.told = 0;
            after.updated_at = next_version(before.updated_at);
            save(&transaction, &after).await?;
            let change = Change::updated(ProgramSnapshot::of(&before), ProgramSnapshot::of(&after));
            let (actor, subject) = (Actor::from(principal), program_subject(id));
            let event = ProgramUpdated(change);
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await
    }

    async fn may_write(
        &self,
        transaction: &TenantTx,
        principal: &Principal,
        program: &Program,
    ) -> Result<(), Error> {
        let (permission, org) = (&PROMOTIONS_WRITE, program.org_id);
        UNIT.require_write_at(principal, transaction, permission, org, program_not_found).await
    }

    /// Xoá chương trình chưa từng bật. Đã từng bật thì ở lại: đơn hàng và hồ sơ còn nhắc tới nó.
    pub(crate) async fn delete_program(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_program(&transaction, id).await?;
            self.may_write(&transaction, principal, &before).await?;
            unchanged(expected, before.updated_at)?;
            if before.activated_at.is_some() {
                return Err(Error::conflict(
                    "promotions.program_was_active",
                    "This promotion was already turned on once and stays on record: end it instead.",
                ));
            }
            // Lần sinh mã trước, mã sau: cùng thứ tự với job đang sinh và với việc xoá tài khoản.
            transaction.delete::<Batch>().filter(Batch::PROGRAM_ID.eq(id)).exec().await?;
            transaction.delete::<Code>().filter(Code::PROGRAM_ID.eq(id)).exec().await?;
            transaction.delete::<Switch>().filter(Switch::PROGRAM_ID.eq(id)).exec().await?;
            transaction.delete::<Program>().filter(Program::ID.eq(id)).exec().await?;
            let event = ProgramDeleted(Change::deleted(ProgramSnapshot::of(&before)));
            let (actor, subject) = (Actor::from(principal), program_subject(id));
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }
}
