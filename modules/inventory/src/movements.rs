//! Phiếu nhập, xuất, điều chỉnh do người lập, và tồn đầu kỳ từ file. Mỗi phiếu ở một kho, ghi trong một transaction: hoặc mọi dòng, hoặc không
//! dòng nào.

use std::collections::BTreeSet;

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::db::{TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use catalog::api::{ShelfLife, VariantInfo};
use modules_money::Money;
use uuid::Uuid;

use crate::book::{Book, Delta, LotFacts, Missing, Paper, QUANTITY_MAX, Slot, Who};
use crate::entity::{Movement, Warehouse, kind};
use crate::errors::{refuse, text};
use crate::events::{MovementPosted, MovementSnapshot};
use crate::goods::Goods;
use crate::permissions::{INVENTORY_ADJUST, INVENTORY_WRITE};
use crate::service::{InventoryService, house_for};

pub(crate) const LINES_MAX: usize = 200;
pub(crate) const REFERENCE_MAX: usize = 100;
pub(crate) const NOTE_MAX: usize = 500;
const LOT_CODE_MAX: usize = 64;

/// Lý do người ta chọn được. `other` thì phải ghi chú.
pub(crate) const REASONS: [&str; 13] = [
    "purchase",
    "production",
    "customer_return",
    "supplier_return",
    "damage",
    "loss",
    "expired",
    "found",
    "internal_use",
    "sample",
    "correction",
    "display",
    "other",
];
/// Lý do hệ thống tự ghi.
pub(crate) mod reason {
    pub(crate) const OPENING: &str = "opening";
    pub(crate) const ORDER: &str = "order";
    pub(crate) const HOLD_EXPIRED: &str = "hold_expired";
    /// Lô đã giữ không giao được nữa: đổi sang lô khác lúc trừ.
    pub(crate) const LOT_REPLACED: &str = "lot_replaced";
    pub(crate) const TRANSFER: &str = "transfer";
    pub(crate) const TRANSFER_CANCELLED: &str = "transfer_cancelled";
    pub(crate) const STOCK_COUNT: &str = "stock_count";
    pub(crate) const CUSTOMER_RETURN: &str = "customer_return";
    /// Lý do nói rằng SỔ sai so với hàng thật, dù ghi bằng phiếu nào: số đếm có từ trước đó không dùng được nữa (`Lot::corrected`).
    pub(crate) const CORRECTIONS: [&str; 4] = [OPENING, "loss", "found", "correction"];
}

/// Lô người ta nêu ở một dòng, chưa kiểm.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LotInput {
    pub code: String,
    pub manufactured_on: Option<Date>,
    pub expires_on: Option<Date>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MovementLine {
    pub variant_id: Uuid,
    /// Có dấu ở phiếu điều chỉnh; phiếu khác thì dương.
    pub quantity: i64,
    pub lot: Option<LotInput>,
    pub unit_cost: Option<Money>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MovementInput {
    pub warehouse_id: Uuid,
    pub kind: String,
    pub reason: String,
    pub reference: Option<String>,
    pub note: Option<String>,
    pub take_held: bool,
    pub lines: Vec<MovementLine>,
}

/// Số lượng của một dòng: từ 1 tới trần.
pub(crate) fn check_quantity(field: String, quantity: i64, problems: &mut Vec<FieldError>) {
    if !(1..=QUANTITY_MAX).contains(&quantity) {
        problems.push(quantity_problem(field));
    }
}

fn quantity_problem(field: String) -> FieldError {
    FieldError::new(field, "range", "must be a whole number between 1 and {max}")
        .with_param("max", QUANTITY_MAX)
}

pub(crate) fn check_line_count(count: usize, problems: &mut Vec<FieldError>) {
    if count == 0 || count > LINES_MAX {
        problems.push(
            FieldError::new("lines", "length", "must have 1 to {max} lines")
                .with_param("max", LINES_MAX),
        );
    }
}

/// Mã lô viết hoa, không khoảng trắng thừa: `l01` và `L01` là một lô.
pub(crate) fn lot_code(raw: &str) -> String {
    raw.trim().to_uppercase()
}

/// Kiểm chữ và ngày của một lô, trước khi biết nó đã có hay chưa.
pub(crate) fn check_lot(
    field: &str,
    lot: Option<LotInput>,
    problems: &mut Vec<FieldError>,
) -> Option<LotInput> {
    let lot = lot?;
    let code = lot_code(&lot.code);
    if code.is_empty() || code.chars().count() > LOT_CODE_MAX || code.contains(char::is_control) {
        problems.push(
            FieldError::new(format!("{field}.code"), "length", "must be 1 to {max} characters")
                .with_param("max", LOT_CODE_MAX),
        );
    }
    if let (Some(made), Some(expires)) = (lot.manufactured_on, lot.expires_on)
        && made > expires
    {
        problems.push(FieldError::new(
            format!("{field}.expires_on"),
            "range",
            "must not be before the date of manufacture",
        ));
    }
    Some(LotInput { code, ..lot })
}

/// Ngày cuối còn dùng được của hàng làm ngày `made`: cộng theo lịch.
fn expiry(made: Date, life: &ShelfLife) -> Option<Date> {
    match life.unit.as_str() {
        "day" => made.checked_add_days(i64::from(life.value)),
        "month" => made.checked_add_months(life.value),
        "year" => made.checked_add_months(life.value.checked_mul(12)?),
        _ => None,
    }
}

/// Tên trường của lô trong lỗi: của thân JSON hay cột của file.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LotFields<'a> {
    pub lot: &'a str,
    pub expires_on: &'a str,
}

/// Cột của file nhập.
pub(crate) const LOT_COLUMNS: LotFields<'static> =
    LotFields { lot: "lot", expires_on: "expires_on" };

/// Lô mà hàng của một dòng vào: lô đã có, hay lô mới với đủ thông tin mà `catalog` đòi.
pub(crate) fn incoming(
    book: &mut Book<'_>,
    slot: Slot,
    info: &VariantInfo,
    lot: Option<&LotInput>,
    fields: LotFields<'_>,
) -> Result<Uuid, Error> {
    let wrong = |problem: FieldError| Error::validation(vec![problem]);
    let Some(lot) = lot else {
        if info.track_lots {
            return Err(wrong(FieldError::new(
                fields.lot,
                "required",
                "must name the lot: this variant is tracked by lot",
            )));
        }
        return book.lot_for(slot, &LotFacts::default());
    };
    let mut facts = LotFacts {
        code: lot.code.clone(),
        manufactured_on: lot.manufactured_on,
        expires_on: lot.expires_on,
    };
    if book.lot_by_code(slot, &lot.code).is_some() {
        // Lô đã có: hàng thôi theo lô rồi vẫn thêm vào nó được, và không phải gõ lại ngày.
        return book.lot_for(slot, &facts);
    }
    if !info.track_lots {
        return Err(wrong(FieldError::new(
            fields.lot,
            "not_tracked",
            "must be left out: this variant is not tracked by lot",
        )));
    }
    if let (None, Some(made), Some(life)) =
        (facts.expires_on, facts.manufactured_on, &info.shelf_life)
    {
        facts.expires_on = expiry(made, life);
    }
    if info.track_expiry && facts.expires_on.is_none() {
        return Err(wrong(FieldError::new(
            fields.expires_on,
            "required",
            "must be given for a new lot: this variant is tracked by expiry date",
        )));
    }
    book.lot_for(slot, &facts)
}

/// Lô mà hàng của một dòng ra: lô nêu tên phải có; không nêu thì hạn gần nhất trước.
pub(crate) fn outgoing(
    book: &Book<'_>,
    slot: Slot,
    lot: Option<&LotInput>,
) -> Result<Option<Uuid>, Error> {
    let Some(lot) = lot else { return Ok(None) };
    match book.lot_by_code(slot, &lot.code) {
        Some(found) => Ok(Some(found.id)),
        None => Err(Error::not_found(
            "inventory.lot_not_found",
            "There is no lot `{code}` of this variant in this warehouse.",
        )
        .with_param("code", &lot.code)),
    }
}

fn check(input: MovementInput) -> Result<(MovementInput, &'static str), Error> {
    let mut problems = Vec::new();
    let kind = [kind::RECEIPT, kind::ISSUE, kind::ADJUSTMENT]
        .into_iter()
        .find(|known| *known == input.kind);
    if kind.is_none() {
        problems.push(FieldError::new(
            "kind",
            "choice",
            "must be `receipt`, `issue` or `adjustment`",
        ));
    }
    if !REASONS.contains(&input.reason.as_str()) {
        problems.push(
            FieldError::new("reason", "choice", "must be one of: {reasons}")
                .with_param("reasons", REASONS.join(", ")),
        );
    }
    let reference = text("reference", input.reference, REFERENCE_MAX, &mut problems);
    let note = text("note", input.note, NOTE_MAX, &mut problems);
    if input.reason == "other" && note.is_none() {
        problems.push(FieldError::new(
            "note",
            "required",
            "must say why when the reason is `other`",
        ));
    }
    check_line_count(input.lines.len(), &mut problems);
    let mut lines = Vec::new();
    for (at, line) in input.lines.into_iter().take(LINES_MAX).enumerate() {
        let field = format!("lines.{at}");
        let signed = kind == Some(kind::ADJUSTMENT);
        if signed && (line.quantity == 0 || line.quantity.saturating_abs() > QUANTITY_MAX) {
            problems.push(
                FieldError::new(
                    format!("{field}.quantity"),
                    "range",
                    "must be a whole number other than 0, between -{max} and {max}",
                )
                .with_param("max", QUANTITY_MAX),
            );
        } else if !signed {
            check_quantity(format!("{field}.quantity"), line.quantity, &mut problems);
        }
        if line.unit_cost.is_some() && kind != Some(kind::RECEIPT) {
            problems.push(FieldError::new(
                format!("{field}.unit_cost"),
                "not_allowed",
                "can only be given on a receipt",
            ));
        }
        if line.unit_cost.is_some_and(Money::is_negative) {
            problems.push(FieldError::new(
                format!("{field}.unit_cost"),
                "range",
                "must not be negative",
            ));
        }
        let lot = check_lot(&format!("{field}.lot"), line.lot, &mut problems);
        lines.push(MovementLine { lot, ..line });
    }
    refuse(problems)?;
    let kind = kind.ok_or_else(|| Error::internal("a movement without a kind passed the check"))?;
    Ok((MovementInput { reference, note, lines, ..input }, kind))
}

impl InventoryService {
    /// Ghi một phiếu do người lập. Trả phiếu; các dòng của nó đọc ở sổ theo `source_id`.
    pub(crate) async fn post_movement(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: MovementInput,
    ) -> Result<Movement, Error> {
        let (input, kind) = check(input)?;
        let goods = self.goods(tenant, input.lines.iter().map(|line| line.variant_id)).await?;
        let permission: &ScopedPermission =
            if kind == kind::ADJUSTMENT { &INVENTORY_ADJUST } else { &INVENTORY_WRITE };
        let org = self.unit_of_house(tenant, principal, permission, input.warehouse_id).await?;
        goods.ensure_seen_at(self.catalog.as_ref(), tenant, principal, org).await?;
        let who = Who::of(principal);
        let (input, goods, who) = (&input, &goods, &who);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let house = house_for(&transaction, principal, permission, input.warehouse_id).await?;
            if input.take_held && kind != kind::ADJUSTMENT {
                // Lấy vào hàng của đơn là quyền điều chỉnh, dù ghi dưới tên phiếu xuất.
                house_for(&transaction, principal, &INVENTORY_ADJUST, house.id).await?;
            }
            let movement = self.post(&transaction, tenant, who, goods, &house, kind, input).await?;
            transaction.commit().await?;
            Ok(movement)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Các biến thể của một phiếu, đều phải là hàng có tồn.
    pub(crate) async fn goods(
        &self,
        tenant: &TenantContext,
        ids: impl IntoIterator<Item = Uuid>,
    ) -> Result<Goods, Error> {
        let ids: BTreeSet<Uuid> = ids.into_iter().collect();
        let goods = Goods::load(self.catalog.as_ref(), tenant, ids.iter().copied()).await?;
        ids.iter().try_for_each(|id| goods.stocked(*id).map(drop))?;
        Ok(goods)
    }

    #[expect(clippy::too_many_arguments)]
    async fn post(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        goods: &Goods,
        house: &Warehouse,
        kind: &'static str,
        input: &MovementInput,
    ) -> Result<Movement, Error> {
        let movement = movement(tenant, who, house, kind, input);
        let paper = Paper {
            kind,
            reason: input.reason.clone(),
            reference: input.reference.clone(),
            source_id: movement.id,
        };
        let variants = input.lines.iter().map(|line| line.variant_id).collect();
        let houses = std::slice::from_ref(house);
        // Chỉ phiếu làm tăng tồn mới lập dòng tồn mới; xuất thứ chưa từng có thì báo thiếu.
        let grows = |line: &MovementLine| kind != kind::ISSUE && line.quantity > 0;
        let missing = if input.lines.iter().any(grows) { Missing::Create } else { Missing::Skip };
        let mut book =
            Book::open(transaction, tenant, &self.outbox, who, houses, &variants, missing).await?;
        for (at, line) in input.lines.iter().enumerate() {
            let slot = Slot { variant_id: line.variant_id, warehouse_id: house.id };
            let lot = line.lot.as_ref();
            if grows(line) {
                let info = goods.stocked(line.variant_id)?;
                let (lot_field, day) =
                    (format!("lines.{at}.lot"), format!("lines.{at}.lot.expires_on"));
                let fields = LotFields { lot: &lot_field, expires_on: &day };
                let lot_id = incoming(&mut book, slot, info, lot, fields)?;
                let change = Delta::on_hand(line.quantity);
                book.apply(slot, lot_id, change, &paper, line.unit_cost)?;
            } else {
                let lot_id = outgoing(&book, slot, lot)?;
                let quantity = line.quantity.saturating_abs();
                book.take(slot, lot_id, quantity, input.take_held, &paper)?;
            }
        }
        if !input.take_held {
            book.spares_orders()?;
        }
        self.record_movement(transaction, tenant, who, movement.clone(), input.lines.len()).await?;
        book.close().await?;
        Ok(movement)
    }

    /// Ghi phiếu và event của nó. `false`: khoá của phiếu đã có phiếu khác dùng, không ghi gì.
    pub(crate) async fn record_movement(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        movement: Movement,
        lines: usize,
    ) -> Result<bool, Error> {
        let event = MovementPosted(MovementSnapshot {
            id: movement.id,
            org_id: movement.org_id,
            warehouse_id: movement.warehouse_id,
            kind: movement.kind.clone(),
            reason: movement.reason.clone(),
            lines: i64::try_from(lines).unwrap_or(i64::MAX),
        });
        let subject = Some(format!("inventory.movement:{}", movement.id));
        // Phiếu không có khoá (`NULL`) thì không bao giờ trùng.
        let target = [Movement::TENANT_ID.key(), Movement::KEY.key()];
        let insert = transaction.insert(movement).on_conflict_do_nothing(target);
        if insert.exec().await? == 0 {
            return Ok(false);
        }
        self.outbox.record(transaction, tenant, who.actor, subject, &event).await?;
        Ok(true)
    }

    /// Tồn đầu kỳ: như phiếu nhập, nhưng chỉ cho lô chưa có dòng sổ nào ở kho đó. Nhờ vậy nhập lại cùng một file không cộng hai lần.
    #[expect(clippy::too_many_arguments)]
    pub(crate) async fn post_opening(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        house: &Warehouse,
        info: &VariantInfo,
        line: MovementLine,
        reference: Option<String>,
    ) -> Result<(), Error> {
        let who = Who::of(principal);
        let variants = BTreeSet::from([line.variant_id]);
        let houses = std::slice::from_ref(house);
        let mut book =
            Book::open(transaction, tenant, &self.outbox, &who, houses, &variants, Missing::Create)
                .await?;
        let slot = Slot { variant_id: line.variant_id, warehouse_id: house.id };
        let code = line.lot.as_ref().map(|lot| lot.code.as_str()).unwrap_or_default();
        if book.lot_by_code(slot, code).is_some() {
            return Err(Error::conflict(
                "inventory.opening_exists",
                "This warehouse already has a stock ledger for the variant (or lot) `{sku}`. Correct it with a stock count.",
            )
            .with_param("sku", &info.sku));
        }
        let input = MovementInput {
            warehouse_id: house.id,
            kind: kind::RECEIPT.to_owned(),
            reason: reason::OPENING.to_owned(),
            reference,
            note: None,
            take_held: false,
            lines: Vec::new(),
        };
        let movement = movement(tenant, &who, house, kind::RECEIPT, &input);
        let paper = Paper {
            kind: kind::RECEIPT,
            reason: input.reason,
            reference: input.reference,
            source_id: movement.id,
        };
        let lot_id = incoming(&mut book, slot, info, line.lot.as_ref(), LOT_COLUMNS)?;
        book.apply(slot, lot_id, Delta::on_hand(line.quantity), &paper, line.unit_cost)?;
        self.record_movement(transaction, tenant, &who, movement, 1).await?;
        book.close().await
    }
}

pub(crate) fn movement(
    tenant: &TenantContext,
    who: &Who,
    house: &Warehouse,
    kind: &str,
    input: &MovementInput,
) -> Movement {
    Movement {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        org_id: house.org_id,
        warehouse_id: house.id,
        kind: kind.to_owned(),
        reason: input.reason.clone(),
        reference: input.reference.clone(),
        note: input.note.clone(),
        key: None,
        asked: None,
        created_by: who.user_id,
        created_by_kind: who.kind.clone(),
        created_at: Timestamp::now(),
    }
}
