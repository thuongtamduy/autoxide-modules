//! Chương trình đang chạy ở một nơi bán, và người mua này được dùng cái nào.
//!
//! Đọc bản vừa commit (`read_latest`): câu trả lời dẫn tới một đơn hàng. Lượt còn lại xét ở đây chỉ để nói trước cho người mua; lúc đặt, lệnh lấy lượt (`uses.rs`) mới quyết.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{AcceptedBy, Cond, Queries, Tenant, count};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use customers::api::Customer;
use modules_common::scope;
use uuid::Uuid;

use super::Buyer;
use crate::codes::normalized;
use crate::engine::{Reason, Rule};
use crate::entity::{Code, Program, Switch, Use, status, trigger, use_status};
use crate::law::{self, Form};
use crate::programs::input::benefit_of;
use crate::programs::{Target, from_json, is_live};
use crate::service::PromotionService;
use crate::settings::{Sharing, sharing};

/// Một chương trình, và các mã đã gõ mở được nó, theo thứ tự gõ. Rỗng: chương trình tự áp dụng.
#[derive(Debug, Clone)]
pub(crate) struct Opened {
    pub program: Program,
    /// Mã như đã gõ, và dòng của nó.
    pub codes: Vec<(String, Code)>,
}

pub(crate) struct Found {
    pub programs: Vec<Opened>,
    pub unknown: Vec<String>,
    pub sharing: Sharing,
}

/// Lượt dùng tính cho người mua này: theo hồ sơ khách HAY tài khoản, vì một người có thể mua lúc chưa có hồ sơ.
pub(crate) fn of_buyer(customer: Option<Uuid>, user: Option<Uuid>) -> Option<Cond<Use>> {
    let mut same = Cond::any();
    if customer.is_none() && user.is_none() {
        return None;
    }
    if let Some(customer) = customer {
        same = same.with(Use::CUSTOMER_ID.eq(Some(customer)));
    }
    if let Some(user) = user {
        same = same.with(Use::USER_ID.eq(Some(user)));
    }
    Some(same)
}

pub(crate) fn counted() -> Cond<Use> {
    Use::STATUS.ne(use_status::RELEASED.to_owned())
}

/// Người mua này đang có một lượt "đơn đầu tiên", của bất cứ chương trình nào. Lúc xem giá và lúc lấy lượt hỏi cùng một câu: giá đã hiện mà lúc đặt lần nào cũng bị từ chối thì họ không mua được gì.
pub(crate) async fn had_first<D: Queries>(db: &D, mine: Cond<Use>) -> Result<bool, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let find = db.find::<Use>().filter(mine).filter(counted());
    let used = find.select((Use::PROGRAM_ID, count::<Use>())).group_by(Use::PROGRAM_ID);
    let used = used.all().await?.into_iter().map(|(program, _)| program);
    let first = db.find::<Program>().filter(Program::ID.is_in(used));
    first.filter(Program::FIRST_ORDER.eq(true)).exists().await
}

/// Số lượt nhiều nhất của một người: của chương trình, và "đơn đầu tiên" thì không bao giờ quá một.
pub(crate) fn per_buyer(program: &Program) -> Option<i64> {
    let own = program.max_uses_per_buyer;
    if program.first_order { Some(own.unwrap_or(1).min(1)) } else { own }
}

/// Các chương trình `programs` đang tắt ở nơi bán có chuỗi nút `chain` (từ nơi bán lên gốc): nút gần nhất có đặt thì quyết.
pub(crate) async fn switched_off<D: Queries>(
    db: &D,
    chain: &[Uuid],
    programs: impl IntoIterator<Item = Uuid>,
) -> Result<BTreeSet<Uuid>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let find = db.find::<Switch>().filter(Switch::PROGRAM_ID.is_in(programs));
    let rows = find.filter(Switch::UNIT_ID.is_in(chain.iter().copied())).all().await?;
    let distance = |one: &Switch| chain.iter().position(|unit| *unit == one.unit_id);
    let mut near: BTreeMap<Uuid, &Switch> = BTreeMap::new();
    for row in &rows {
        let nearer = near.get(&row.program_id).is_none_or(|one| distance(row) < distance(one));
        if nearer {
            near.insert(row.program_id, row);
        }
    }
    Ok(near.into_iter().filter(|(_, row)| !row.enabled).map(|(id, _)| id).collect())
}

impl PromotionService {
    /// Chương trình tự áp dụng đang chạy ở nút `org`, và chương trình của các mã gõ vào. Mã nào không mở được gì, vì bất cứ lý do nào, nằm trong `unknown`.
    pub(crate) async fn live_programs(
        &self,
        tenant: &TenantContext,
        org: Uuid,
        currency: Currency,
        codes: &[String],
        now: Timestamp,
    ) -> Result<Found, Error> {
        let read = tenant.db().read_latest();
        let chain = scope::chain(&read, tenant, org).await?;
        let sharing = sharing(&read, &chain).await?;
        let typed: Vec<(&String, String)> =
            codes.iter().map(|raw| (raw, normalized(raw))).collect();
        let wanted: BTreeSet<String> =
            typed.iter().map(|(_, code)| code.clone()).filter(|code| !code.is_empty()).collect();
        let rows = match wanted.is_empty() {
            true => Vec::new(),
            false => read.find::<Code>().filter(Code::CODE.is_in(wanted)).all().await?,
        };
        let rows: HashMap<String, Code> =
            rows.into_iter().map(|row| (row.code.clone(), row)).collect();
        let by_code: BTreeSet<Uuid> = rows.values().map(|row| row.program_id).collect();
        let here = Program::ORG_ID.is_in(chain.iter().copied());
        let open = Cond::any()
            .with(Program::TRIGGER.eq(trigger::AUTOMATIC.to_owned()))
            .with(Program::ID.is_in(by_code));
        let find = read.find::<Program>().filter(Program::STATUS.eq(status::ACTIVE.to_owned()));
        let find = find.filter(here).filter(open).filter(Program::ENDS_AT.gt(now));
        let find = find.filter(Program::STARTS_AT.lte(now));
        let find = find.filter(Program::CURRENCY.eq(currency.code().to_owned()));
        let programs = find.order_asc(Program::ID).all().await?;
        let off = switched_off(&read, &chain, programs.iter().map(|one| one.id)).await?;
        let programs: BTreeMap<Uuid, Program> = programs
            .into_iter()
            .filter(|one| is_live(one, now) && !off.contains(&one.id))
            .map(|one| (one.id, one))
            .collect();

        let mut opened: BTreeMap<Uuid, Opened> = BTreeMap::new();
        let mut unknown = Vec::new();
        for program in programs.values().filter(|one| one.trigger == trigger::AUTOMATIC) {
            opened.insert(program.id, Opened { program: program.clone(), codes: Vec::new() });
        }
        let mut seen = BTreeSet::new();
        for (raw, code) in typed {
            // Cùng một mã gõ hai kiểu là một mã.
            if !seen.insert(code.clone()) {
                continue;
            }
            let row = rows.get(&code).filter(|row| usable(row, now));
            let program = row.and_then(|row| programs.get(&row.program_id));
            let program = program.filter(|one| one.trigger == trigger::CODE);
            match (row, program) {
                (Some(row), Some(program)) => {
                    let new = || Opened { program: program.clone(), codes: Vec::new() };
                    let one = opened.entry(program.id).or_insert_with(new);
                    one.codes.push((raw.clone(), row.clone()));
                }
                _ => unknown.push(raw.clone()),
            }
        }
        Ok(Found { programs: opened.into_values().collect(), unknown, sharing })
    }

    /// Chương trình thành thứ phép tính đọc được, với phần của người mua đã xét xong.
    pub(crate) async fn rules(
        &self,
        tenant: &TenantContext,
        buyer: Buyer,
        groups: &[Uuid],
        opened: Vec<Opened>,
        typed: bool,
        day: Date,
    ) -> Result<Vec<Judged>, Error> {
        // Có gõ mã thì hỏi như nhau dù mã mở được gì: số câu hỏi database không được nói mã nào có thật.
        let used = self.uses_of(tenant, buyer, &opened, typed).await?;
        let mut rules = Vec::with_capacity(opened.len());
        for Opened { program, codes } in opened {
            // Mỗi chương trình một mã mỗi đơn: mã đầu tiên còn dùng được. Mã đã chết đứng trước không được che mã sống đứng sau, và cũng không được trả lời khác mã không có.
            let alive = |(_, row): &(String, Code)| spent_code(row, buyer, &used.codes).is_none();
            let chosen = codes.iter().position(alive).unwrap_or(0);
            // Lý do thật chỉ nói cho mã mà website tự đưa ra (`shop.rs`); mã riêng của ai đó thì trả lời như mã không có.
            let shown =
                |row: &Code| program.listed && row.batch_id.is_none() && row.max_uses.is_none();
            let (mut code, mut spare) = (None, Vec::new());
            for (at, one) in codes.into_iter().enumerate() {
                if at == chosen {
                    code = Some(one);
                } else {
                    let (alive, open) = (alive(&one), shown(&one.1));
                    spare.push(Spare { alive, open, code: one.0 });
                }
            }
            let wanted: BTreeSet<Uuid> = from_json(&program.group_ids)?;
            let mut closed = None;
            if !wanted.is_empty() {
                if buyer.customer_id.is_none() && buyer.user_id.is_none() {
                    closed = Some(Reason::SignIn);
                } else if !groups.iter().any(|group| wanted.contains(group)) {
                    closed = Some(Reason::NotForBuyer);
                }
            }
            if program.first_order && closed.is_none() {
                closed = match buyer.first_order {
                    None => Some(Reason::SignIn),
                    Some(false) => Some(Reason::NotFirstOrder),
                    Some(true) if used.first => Some(Reason::NotFirstOrder),
                    Some(true) => None,
                };
            }
            if closed.is_none() {
                closed = spent(&program, code.as_ref().map(|(_, code)| code), buyer, &used);
            }
            let targets = |raw: &str| -> Result<BTreeSet<Uuid>, Error> {
                Ok(from_json::<Vec<Target>>(raw)?.into_iter().map(|target| target.id).collect())
            };
            let benefit = benefit_of(&program)?;
            let cap = |form| match self.config.law {
                true => law::cap(form, &program.exemption, day),
                false => Ok(None),
            };
            let (legal_cap, cut_cap) = (cap(Form::of(&benefit))?, cap(Form::PriceCut)?);
            // Khai theo giá vốn: luật bỏ trần theo giá bán, còn trần thường thì đo trên giá vốn, nếu lời khai được đối chiếu.
            let at_cost = benefit.is_gift() && legal_cap.is_none() && cut_cap.is_some();
            let cost_cap = match at_cost && program.cost_compared {
                true => Some(law::plain_cap(Form::Gift, day)?.0),
                false => None,
            };
            let open = code.as_ref().map_or(program.listed, |(_, row)| shown(row));
            let rule = Rule {
                id: program.id,
                benefit,
                cap: program.cap_minor,
                include: targets(&program.include)?,
                exclude: targets(&program.exclude)?,
                gifts: targets(&program.gifts)?,
                min_amount: program.min_amount_minor,
                min_quantity: program.min_quantity,
                priority: program.priority,
                exclusive: program.exclusive,
                group: program.exclusion_group.clone(),
                with_price_lists: program.with_price_lists,
                code_id: code.as_ref().map(|(_, row)| row.id),
                code: code.map(|(typed, _)| typed),
                budget_left: program.budget_minor.map(|most| (most - program.used_minor).max(0)),
                legal_cap,
                cut_cap,
                cost_cap,
                enforce: self.config.enforce,
                closed,
                title: program.title,
                title_en: program.title_en,
            };
            rules.push(Judged { rule, open, spare });
        }
        Ok(rules)
    }

    /// Hồ sơ của người mua. Luôn hỏi: nhóm, hạng quyết chương trình nào dành cho họ, và tuổi quyết hàng nào không được khuyến mại.
    pub(super) async fn buyer_of(
        &self,
        tenant: &TenantContext,
        buyer: Buyer,
    ) -> Result<Option<Customer>, Error> {
        let Some(id) = buyer.customer_id else { return Ok(None) };
        Ok(self.customers.customers(tenant, &[id]).await?.remove(&id))
    }

    /// Lượt người mua này đã dùng: theo chương trình, và theo mã.
    async fn uses_of(
        &self,
        tenant: &TenantContext,
        buyer: Buyer,
        opened: &[Opened],
        typed: bool,
    ) -> Result<Used, Error> {
        let mut used = Used::default();
        let Some(_) = of_buyer(buyer.customer_id, buyer.user_id) else { return Ok(used) };
        let mine = || of_buyer(buyer.customer_id, buyer.user_id).unwrap_or_else(Cond::any);
        let read = tenant.db().read_latest();
        let limited = opened.iter().filter(|one| per_buyer(&one.program).is_some());
        let programs: Vec<Uuid> = limited.map(|one| one.program.id).collect();
        if typed || !programs.is_empty() {
            let find = read.find::<Use>().filter(mine()).filter(counted());
            let find = find.filter(Use::PROGRAM_ID.is_in(programs));
            let rows = find.select((Use::PROGRAM_ID, count::<Use>())).group_by(Use::PROGRAM_ID);
            used.programs = rows.all().await?.into_iter().collect();
        }
        let codes = opened.iter().flat_map(|one| &one.codes).map(|(_, code)| code);
        let codes = codes.filter(|code| code.max_uses_per_buyer.is_some());
        let codes: Vec<Option<Uuid>> = codes.map(|code| Some(code.id)).collect();
        if typed || !codes.is_empty() {
            let find = read.find::<Use>().filter(mine()).filter(counted());
            let find = find.filter(Use::CODE_ID.is_in(codes));
            let rows = find.select((Use::CODE_ID, count::<Use>())).group_by(Use::CODE_ID);
            let rows = rows.all().await?;
            used.codes = rows.into_iter().filter_map(|(id, count)| Some((id?, count))).collect();
        }
        if typed || opened.iter().any(|one| one.program.first_order) {
            used.first = had_first(&read, mine()).await?;
        }
        Ok(used)
    }
}

/// Một chương trình đã xét xong phần của người mua.
#[derive(Debug, Clone)]
pub(crate) struct Judged {
    pub rule: Rule,
    /// Lý do không được dùng nói ra được.
    pub open: bool,
    pub spare: Vec<Spare>,
}

/// Mã khác của cùng chương trình, đã gõ nhưng không dùng tới.
#[derive(Debug, Clone)]
pub(crate) struct Spare {
    /// Chính nó thì còn dùng được.
    pub alive: bool,
    /// Như [`Judged::open`], của riêng mã này.
    pub open: bool,
    pub code: String,
}

#[derive(Debug, Clone, Default)]
struct Used {
    programs: HashMap<Uuid, i64>,
    codes: HashMap<Uuid, i64>,
    /// Đã có lượt "đơn đầu tiên".
    first: bool,
}

/// Mã còn dùng được, chưa xét ai dùng.
pub(crate) fn usable(code: &Code, now: Timestamp) -> bool {
    code.active && code.expires_at.is_none_or(|end| now < end)
}

fn full(most: Option<i64>, used: i64) -> bool {
    most.is_some_and(|most| used >= most)
}

/// Nhóm khách của người mua, và hạng của họ trong chương trình khách hàng thường xuyên: hai loại ID không bao giờ trùng nhau, nên điều kiện nhận cả hai ở cùng một chỗ.
pub(super) fn groups_of(customer: Option<&Customer>) -> Vec<Uuid> {
    let group = customer.and_then(|one| one.group.as_ref()).map(|one| one.id);
    let tier = customer.and_then(|one| one.tier.as_ref()).map(|one| one.id);
    group.into_iter().chain(tier).collect()
}

/// Giới hạn mỗi người mà không biết là ai thì phải đăng nhập.
fn spent_by(buyer: Buyer, most: Option<i64>, used: Option<&i64>) -> Option<Reason> {
    let known = buyer.customer_id.is_some() || buyer.user_id.is_some();
    match most {
        Some(_) if !known => Some(Reason::SignIn),
        Some(most) if used.copied().unwrap_or(0) >= most => Some(Reason::UsedUp),
        _ => None,
    }
}

/// Riêng mã này hết lượt chưa.
fn spent_code(code: &Code, buyer: Buyer, used: &HashMap<Uuid, i64>) -> Option<Reason> {
    if full(code.max_uses, code.used_count) {
        return Some(Reason::UsedUp);
    }
    spent_by(buyer, code.max_uses_per_buyer, used.get(&code.id))
}

/// Chương trình, hay mã đã mở nó, hết lượt chưa.
fn spent(program: &Program, code: Option<&Code>, buyer: Buyer, used: &Used) -> Option<Reason> {
    if full(program.max_uses, program.used_count) || full(program.budget_minor, program.used_minor)
    {
        return Some(Reason::UsedUp);
    }
    let own = used.programs.get(&program.id);
    spent_by(buyer, per_buyer(program), own)
        .or_else(|| code.and_then(|code| spent_code(code, buyer, &used.codes)))
}
