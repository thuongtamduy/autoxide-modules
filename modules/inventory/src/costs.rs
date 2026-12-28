//! Giá vốn: hỏi giá bình quân của biến thể ở nơi bán, và khai lại giá vốn của hàng ĐANG nằm trong kho (hàng có từ trước khi có giá vốn, hoá đơn về sau hàng, chi phí
//! mua về muộn). Hàng đã bán thì giữ giá đã mang theo: sửa giá vốn của kỳ đã qua là việc của kế toán.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Queries as _, TenantTx, sum};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{OrgTree, TenantContext};
use modules_money::{Money, Ratio, RoundingMode};
use uuid::Uuid;

use crate::api::{MAX_IDS, StockQuery, UnitCost};
use crate::availability::too_many;
use crate::book::{Book, Missing, Paper, Slot, Who};
use crate::entity::{Lot, Movement, Warehouse, kind};
use crate::errors::{approvable, not_on_hand, refuse, text};
use crate::goods::{Goods, bundles};
use crate::movements::{
    LotInput, MovementInput, NOTE_MAX, REFERENCE_MAX, check_currency, check_line_count, check_lot,
    movement, outgoing, reason,
};
use crate::permissions::INVENTORY_COSTS_MANAGE;
use crate::requests::{COSTS, Once};
use crate::service::{InventoryService, house_for};
use crate::warehouses::usable;
use crate::worth::{Worth, wrong};

/// Đổi giá vốn thế nào.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NewCost {
    /// Mỗi cái đang có trong lô đáng chừng này.
    Each(Money),
    /// Cả lô thêm (hay bớt, khi âm) chừng này: phí chở về, chiết khấu nhà cung cấp trả sau.
    Add(Money),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CostLine {
    pub variant_id: Uuid,
    pub lot: Option<LotInput>,
    pub cost: NewCost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CostInput {
    pub warehouse_id: Uuid,
    pub reference: Option<String>,
    pub note: Option<String>,
    pub lines: Vec<CostLine>,
}

fn check(input: CostInput) -> Result<CostInput, Error> {
    let mut problems = Vec::new();
    let reference = text("reference", input.reference, REFERENCE_MAX, &mut problems);
    let note = text("note", input.note, NOTE_MAX, &mut problems);
    check_line_count(input.lines.len(), &mut problems);
    let mut seen = HashSet::new();
    let mut lines = Vec::new();
    for (at, line) in input.lines.into_iter().enumerate() {
        let lot = check_lot(&format!("lines.{at}.lot"), line.lot, &mut problems);
        let code = lot.as_ref().map(|lot| lot.code.clone()).unwrap_or_default();
        if !seen.insert((line.variant_id, code)) {
            let field = format!("lines.{at}");
            problems.push(FieldError::new(field, "repeated", "must name each lot once"));
        }
        if matches!(line.cost, NewCost::Each(unit) if unit.is_negative()) {
            let field = format!("lines.{at}.unit_cost");
            problems.push(FieldError::new(field, "range", "must not be negative"));
        }
        lines.push(CostLine { lot, ..line });
    }
    refuse(problems)?;
    Ok(CostInput { reference, note, lines, ..input })
}

/// Giá vốn mới của lô đang có `on_hand` cái và đáng `before`.
fn worth_after(
    variant_id: Uuid,
    on_hand: i64,
    before: Worth,
    cost: NewCost,
) -> Result<Worth, Error> {
    match cost {
        NewCost::Each(unit) => Worth::each(on_hand, unit),
        NewCost::Add(more) => {
            let known = before.cost().filter(|_| before.costed() == on_hand);
            let known = known.ok_or_else(|| {
                Error::conflict(
                    "inventory.cost_unknown",
                    "Not all goods of the variant `{variant_id}` in this lot have a cost yet, so nothing can be added to it. Give their unit cost first.",
                )
                .with_param("variant_id", variant_id)
            })?;
            let total = known.plus(more).map_err(wrong)?;
            if total.is_negative() {
                return Err(Error::conflict(
                    "inventory.cost_below_zero",
                    "The goods of the variant `{variant_id}` would cost less than nothing.",
                )
                .with_param("variant_id", variant_id));
            }
            Worth::new(on_hand, total)
        }
    }
}

impl InventoryService {
    /// Khai lại giá vốn của vài lô ở một kho: mọi dòng hay không dòng nào.
    pub(crate) async fn set_costs(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        key: Option<String>,
        input: CostInput,
    ) -> Result<Movement, Error> {
        approvable(principal)?;
        let input = &check(input)?;
        let once = &Once::new(COSTS, key.as_deref(), input)?;
        let currency = self.catalog.currency(tenant).await?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let permission = &INVENTORY_COSTS_MANAGE;
            let house = house_for(&transaction, principal, permission, input.warehouse_id).await?;
            let id = Uuid::now_v7();
            if let Some(id) = once.claim(&transaction, &house, id).await? {
                let find = transaction.find::<Movement>().filter(Movement::ID.eq(id));
                return find.one().await?.ok_or_else(|| Error::internal("a movement vanished"));
            }
            let made =
                self.value(&transaction, tenant, principal, &house, input, currency, id).await?;
            transaction.commit().await?;
            Ok(made)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Phần ghi của [`set_costs`](Self::set_costs), cho cả file nhập.
    #[expect(clippy::too_many_arguments)]
    pub(crate) async fn value(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        house: &Warehouse,
        input: &CostInput,
        currency: Currency,
        id: Uuid,
    ) -> Result<Movement, Error> {
        let who = Who::of(principal);
        let variants: BTreeSet<Uuid> = input.lines.iter().map(|line| line.variant_id).collect();
        let houses = std::slice::from_ref(house);
        let missing = Missing::Skip;
        let mut book =
            Book::open(transaction, tenant, &self.outbox, &who, houses, &variants, missing).await?;
        let reference = input.reference.clone();
        let made = MovementInput {
            note: input.note.clone(),
            ..MovementInput::made(house.id, kind::COST, reason::COST, reference)
        };
        let movement = Movement { id, ..movement(tenant, &who, house, kind::COST, &made) };
        let paper = Paper {
            kind: kind::COST,
            reason: made.reason,
            reference: made.reference,
            source_id: movement.id,
        };
        for (at, line) in input.lines.iter().enumerate() {
            let slot = Slot { variant_id: line.variant_id, warehouse_id: house.id };
            let named = outgoing(&book, slot, line.lot.as_ref())?;
            let own = named.or_else(|| book.lot_by_code(slot, "").map(|lot| lot.id));
            let own = own.and_then(|id| book.lot(slot, id)).filter(|lot| lot.on_hand > 0);
            let (id, on_hand) =
                own.map(|lot| (lot.id, lot.on_hand)).ok_or_else(|| not_on_hand(line.variant_id))?;
            let (NewCost::Each(money) | NewCost::Add(money)) = line.cost;
            // Khai lại đơn giá thì đổi được cả thứ tiền của lô: giá cũ bị bỏ hẳn.
            let kept = matches!(line.cost, NewCost::Add(_));
            if kept || money.currency() != currency {
                let field = format!("lines.{at}.currency");
                let lot = line.lot.as_ref();
                check_currency(&book, slot, lot, money.currency(), currency, &field)?;
            }
            let before = book.worth(slot, id)?;
            let worth = worth_after(line.variant_id, on_hand, before, line.cost)?;
            book.revalue(slot, id, worth, &paper)?;
        }
        let lines = input.lines.len();
        self.record_movement(transaction, tenant, &who, movement.clone(), lines).await?;
        book.close().await?;
        Ok(movement)
    }

    /// Giá bình quân của `query.variant_ids` ở các kho phục vụ nơi bán. `reader`: người hỏi, thì chỉ tính các kho mà họ được xem giá; module khác hỏi thì `None`.
    pub(crate) async fn unit_costs_at(
        &self,
        tenant: &TenantContext,
        query: StockQuery<'_>,
        reader: Option<&Principal>,
    ) -> Result<Vec<UnitCost>, Error> {
        if query.variant_ids.len() > MAX_IDS {
            return Err(too_many());
        }
        let asked: BTreeSet<Uuid> = query.variant_ids.iter().copied().collect();
        if asked.is_empty() {
            return Ok(Vec::new());
        }
        let goods = Goods::load(self.catalog.as_ref(), tenant, asked.iter().copied()).await?;
        let combos: Vec<Uuid> = asked.iter().copied().filter(|id| goods.is_bundle(*id)).collect();
        let combos = bundles(self.catalog.as_ref(), tenant, &combos).await?;
        // Món không có tồn (dịch vụ, hàng số) không có giá vốn ở kho: bỏ qua nó, không phải là thiếu giá.
        let inside = combos.values().flatten().map(|(id, _)| *id);
        let parts = Goods::load(self.catalog.as_ref(), tenant, inside.clone()).await?;
        let single: BTreeSet<Uuid> = asked.iter().copied().chain(inside).collect();
        let read = tenant.db().read_latest();
        OrgTree::ensure_exists(&read, tenant.id(), query.org_id).await?;
        let mut houses = usable(&read, tenant, query.org_id.as_uuid()).await?;
        if let Some(only) = query.warehouse_id {
            houses.retain(|house| house.id == only);
        }
        if let Some(reader) = reader {
            let units = houses.iter().map(|house| house.org_id);
            let seen = self.units_with_costs(tenant, reader, units).await?;
            houses.retain(|house| seen.contains(&house.org_id));
        }
        let find = read.find::<Lot>().filter(Lot::VARIANT_ID.is_in(single));
        let find = find.filter(Lot::WAREHOUSE_ID.is_in(houses.iter().map(|house| house.id)));
        let what = (Lot::VARIANT_ID, Lot::COST_CURRENCY, sum(Lot::COSTED), sum(Lot::COST_MINOR));
        let rows = find.filter(Lot::COSTED.gt(0)).select(what);
        let rows = rows.group_by(Lot::VARIANT_ID).group_by(Lot::COST_CURRENCY).all().await?;
        // `None`: các kho tính bằng hai thứ tiền, không có số bình quân nào đúng.
        let mut known: BTreeMap<Uuid, Option<Worth>> = BTreeMap::new();
        for (variant_id, code, costed, minor) in rows {
            let worth = Worth::read(costed, minor, code.as_deref())?;
            known.entry(variant_id).and_modify(|known| *known = None).or_insert(Some(worth));
        }
        let mut answers = Vec::new();
        for id in asked {
            let found = match combos.get(&id) {
                Some(contents) => together(contents, &parts, &known)?.map(|cost| (cost, 0)),
                None => match known.get(&id).copied().flatten() {
                    Some(worth) => worth.average()?.map(|cost| (cost, worth.costed())),
                    None => None,
                },
            };
            answers.extend(found.map(|(cost, goods)| UnitCost {
                variant_id: id,
                amount_minor: cost.minor(),
                currency: cost.currency(),
                goods,
            }));
        }
        Ok(answers)
    }
}

/// Giá vốn của một combo: từng món trong nó. Thiếu giá một món thì không biết.
fn together(
    contents: &[(Uuid, i64)],
    goods: &Goods,
    known: &BTreeMap<Uuid, Option<Worth>>,
) -> Result<Option<Money>, Error> {
    let mut total: Option<Money> = None;
    for (part, each) in contents {
        if goods.get(*part).is_some() && !goods.is_tracked(*part) {
            continue;
        }
        let Some(worth) = known.get(part).copied().flatten() else { return Ok(None) };
        let Some(cost) = worth.cost() else { return Ok(None) };
        let ratio = Ratio::new(*each, worth.costed()).map_err(wrong)?;
        let cost = cost.times_ratio(ratio, RoundingMode::HalfUp).map_err(wrong)?;
        total = match total {
            None => Some(cost),
            Some(total) if total.currency() == cost.currency() => {
                Some(total.plus(cost).map_err(wrong)?)
            }
            Some(_) => return Ok(None),
        };
    }
    Ok(total)
}
