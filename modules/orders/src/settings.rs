//! Cách bán của một cửa hàng: phương thức trả tiền, cách làm tròn thuế, các thời hạn. Mỗi nút đặt phần của mình; chỗ bỏ trống lấy của nút trên gần nhất,
//! rồi tới mặc định ở đây. Quyền trả hàng do luật đặt không nằm ở đây: nó có dù cửa hàng đặt gì (`returns.rs`).

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Executor, Handle, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use modules_common::scope;
use modules_money::{RuleBook, TaxMethod};
use uuid::Uuid;

use crate::entity::Settings;
use crate::events::SettingsChanged;
use crate::law;
use crate::permissions::{ORDERS_MANAGE, ORDERS_READ};
use crate::service::{OrderService, next_version};
use crate::text;

/// Giờ chờ tiền chuyển khoản trước khi đơn tự huỷ.
const PAYMENT_HOURS: i32 = 24;
/// Giờ cửa hàng có để trả lời đơn trả tiền khi nhận. Luật chỉ nói "thời hạn hợp lý"; ba ngày đủ qua cuối tuần.
const ANSWER_HOURS: i32 = 72;
const HOURS_MAX: i32 = 24 * 30;
/// Không nhận trả vì đổi ý, cho tới khi cửa hàng công bố là nhận.
const RETURN_DAYS: i32 = 0;
const RETURN_DAYS_MAX: i32 = 365;
/// Dịch vụ giao hàng thuộc nhóm 10% đang được giảm (`docs/DECISIONS.md`).
const SHIPPING_TAX: &str = "vat.standard_reducible";

/// Cách bán có hiệu lực ở một nút.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shop {
    pub tax_method: TaxMethod,
    pub cod: bool,
    pub bank_transfer: bool,
    pub bank_instructions: Option<String>,
    pub payment_hours: i32,
    pub answer_hours: i32,
    /// Trả vì đổi ý được trong chừng này ngày từ lúc đơn được ghi là đã giao; 0: không nhận.
    pub return_days: i32,
    pub shipping_tax_category: String,
}

/// Thứ một nút đặt cho mình; `None`: theo nút trên.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SettingsInput {
    pub tax_method: Option<String>,
    pub cod: Option<bool>,
    pub bank_transfer: Option<bool>,
    pub bank_instructions: Option<String>,
    pub payment_hours: Option<i32>,
    pub answer_hours: Option<i32>,
    pub return_days: Option<i32>,
    pub shipping_tax_category: Option<String>,
}

/// Cách bán ở nút `org`. Một câu tìm các nút trên, một câu đọc.
pub(crate) async fn shop<D>(db: &D, tenant: &TenantContext, org: Uuid) -> Result<Shop, Error>
where
    D: Handle + Executor,
    autoxide_kernel::db::Tenant: autoxide_kernel::db::AcceptedBy<D::Access>,
{
    let chain = scope::chain(db, tenant, org).await?;
    let find = db.find::<Settings>().filter(Settings::ORG_ID.is_in(chain.iter().copied()));
    let rows: HashMap<Uuid, Settings> =
        find.all().await?.into_iter().map(|row| (row.org_id, row)).collect();
    let near: Vec<&Settings> = chain.iter().filter_map(|org| rows.get(org)).collect();
    let bank_instructions = near.iter().find_map(|row| row.bank_instructions.clone());
    Ok(Shop {
        tax_method: near
            .iter()
            .find_map(|row| TaxMethod::parse(row.tax_method.as_deref()?))
            .unwrap_or(TaxMethod::PerRate),
        cod: near.iter().find_map(|row| row.cod).unwrap_or(true),
        // Không nói chuyển vào đâu thì không nhận chuyển khoản được.
        bank_transfer: near.iter().find_map(|row| row.bank_transfer).unwrap_or(true)
            && bank_instructions.is_some(),
        bank_instructions,
        payment_hours: near.iter().find_map(|row| row.payment_hours).unwrap_or(PAYMENT_HOURS),
        answer_hours: near.iter().find_map(|row| row.answer_hours).unwrap_or(ANSWER_HOURS),
        return_days: near.iter().find_map(|row| row.return_days).unwrap_or(RETURN_DAYS),
        shipping_tax_category: near
            .iter()
            .find_map(|row| row.shipping_tax_category.clone())
            .unwrap_or_else(|| SHIPPING_TAX.to_owned()),
    })
}

/// Cách bán của một nút, và phần chính nút đó đặt (`None`: chưa đặt gì).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SettingsView {
    pub org_id: Uuid,
    pub own: Option<Settings>,
    pub shop: Shop,
}

impl SettingsView {
    /// Phiên bản; nút chưa đặt gì cũng có một phiên bản, để hai người đặt lần đầu không ghi đè nhau.
    pub(crate) fn version(&self) -> Timestamp {
        self.own.as_ref().map_or(Timestamp::UNIX_EPOCH, |row| row.updated_at)
    }
}

fn check(input: SettingsInput) -> Result<SettingsInput, Error> {
    let mut problems = Vec::new();
    if let Some(raw) = &input.tax_method {
        text::choice("tax_method", raw, &["per_rate", "per_line"], &mut problems);
    }
    let bank = input.bank_instructions.as_deref();
    let bank_instructions = text::note("bank_instructions", bank, text::NOTE_MAX, &mut problems);
    let limits = [
        ("payment_hours", input.payment_hours, 1, HOURS_MAX),
        ("answer_hours", input.answer_hours, 1, HOURS_MAX),
        ("return_days", input.return_days, 0, RETURN_DAYS_MAX),
    ];
    for (field, value, min, max) in limits {
        if let Some(value) = value {
            text::range(field, value.into(), min.into(), max.into(), &mut problems);
        }
    }
    if let Some(category) = &input.shipping_tax_category {
        let today = law::today(Timestamp::now());
        let book = RuleBook::vietnam().map_err(Error::internal)?;
        if book.treatment_on(category, today).is_err() {
            problems.push(autoxide_kernel::error::FieldError::new(
                "shipping_tax_category",
                "unknown",
                "must be a tax category such as `vat.standard`",
            ));
        }
    }
    text::finish(problems)?;
    Ok(SettingsInput { bank_instructions, ..input })
}

impl OrderService {
    pub(crate) async fn settings_of(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
    ) -> Result<SettingsView, Error> {
        let read = tenant.db().read_latest();
        principal.require_at(&read, &ORDERS_READ, scope::target(org)).await?;
        let own = read.find::<Settings>().filter(Settings::ORG_ID.eq(org)).one().await?;
        Ok(SettingsView { org_id: org, own, shop: shop(&read, tenant, org).await? })
    }

    /// Thay trọn phần nút `org` đặt.
    pub(crate) async fn save_settings(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
        input: SettingsInput,
        expected: Option<Timestamp>,
    ) -> Result<SettingsView, Error> {
        let input = &check(input)?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            principal.require_write_at(&transaction, &ORDERS_MANAGE, scope::target(org)).await?;
            OrgTree::ensure_exists(&transaction, tenant.id(), OrgId::from_uuid(org)).await?;
            // Lần đặt đầu tiên chưa có dòng nào để khoá.
            transaction.lock_key(&format!("orders.settings:{org}")).await?;
            let find = transaction.find::<Settings>().filter(Settings::ORG_ID.eq(org));
            let before = find.for_update().one().await?;
            let current = before.as_ref().map_or(Timestamp::UNIX_EPOCH, |row| row.updated_at);
            if expected.is_some_and(|seen| seen != current) {
                return Err(version::changed());
            }
            let now = Timestamp::now();
            let after = Settings {
                id: before.as_ref().map_or_else(Uuid::now_v7, |row| row.id),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: org,
                tax_method: input.tax_method.clone(),
                cod: input.cod,
                bank_transfer: input.bank_transfer,
                bank_instructions: input.bank_instructions.clone(),
                payment_hours: input.payment_hours,
                answer_hours: input.answer_hours,
                return_days: input.return_days,
                shipping_tax_category: input.shipping_tax_category.clone(),
                updated_at: before.as_ref().map_or(now, |row| next_version(row.updated_at)),
            };
            if before.is_some() {
                transaction.delete::<Settings>().filter(Settings::ID.eq(after.id)).exec().await?;
            }
            transaction.insert(after.clone()).exec().await?;
            let shop = shop(&transaction, tenant, org).await?;
            let event = SettingsChanged {
                org_id: org,
                tax_method: after.tax_method.clone(),
                cod: after.cod,
                bank_transfer: after.bank_transfer,
            };
            let subject = Some(format!("orders.settings:{org}"));
            let actor = Actor::from(principal);
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
            transaction.commit().await?;
            Ok(SettingsView { org_id: org, own: Some(after), shop })
        };
        tenant.db().write_with_retry(work).await
    }
}
