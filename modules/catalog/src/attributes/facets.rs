//! Chỉ mục lọc `catalog_facet`: mỗi biến thể một dòng cho mỗi giá trị lọc được. Suy ra từ khối sản phẩm và ghi CÙNG transaction, nên
//! không bao giờ lệch.
//!
//! Theo biến thể chứ không theo sản phẩm, vì "màu đỏ, cỡ M" phải là MỘT biến thể vừa đỏ vừa M, không phải áo đỏ cỡ S và áo xanh cỡ M.

use std::collections::{BTreeSet, HashMap, HashSet};

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use serde_json::Value;
use uuid::Uuid;

use super::definitions::Kind;
use super::entity::{FROM_OPTION, Facet};
use super::values::{Decimal, ValueFull};
use crate::products::ProductFull;
use crate::variants_label;

/// (biến thể, nguồn, mã, giá trị).
type Key = (Uuid, Uuid, String, String);

/// Số biến thể mỗi câu xoá.
const VARIANTS_PER_QUERY: usize = 500;
/// Trần số dòng của một sản phẩm: số biến thể nhân số giá trị, mà lệnh sửa ghi tất cả trong một transaction.
const ROWS_MAX: usize = 10_000;

/// Các dòng `full` phải có.
fn wanted(full: &ProductFull) -> BTreeSet<Key> {
    let mut owned: HashMap<Uuid, Vec<&ValueFull>> = HashMap::new();
    // Đã có cột nói thay (`variants_label.rs`) thì trang không hiện thuộc tính, nên cũng không lọc theo nó.
    let said =
        |one: &&ValueFull| !variants_label::superseded(full, one.row.owner_id, &one.row.code);
    for one in full.attributes.iter().filter(said) {
        owned.entry(one.row.owner_id).or_default().push(one);
    }
    let of = |owner: Uuid| owned.get(&owner).map(Vec::as_slice).unwrap_or_default();
    let mut keys = BTreeSet::new();
    for variant in &full.variants {
        let id = variant.row.id;
        for (code, value) in &variant.choice {
            keys.insert((id, FROM_OPTION, code.clone(), value.clone()));
        }
        // Giá trị riêng của biến thể thay giá trị của sản phẩm. Tuỳ chọn cùng mã cũng vậy: áo khai chung "màu: đỏ, xanh" mà biến thể này
        // là đỏ thì nó chỉ đỏ.
        let own: HashSet<Uuid> = of(id).iter().map(|one| one.row.attribute_id).collect();
        let shared = of(full.product.id).iter().filter(|one| {
            let chosen = one.kind.has_choices() && variant.choice.contains_key(&one.row.code);
            // Biến thể này đã nói bằng cột (các biến thể khác thì chưa): trang của nó hiện cột, không hiện giá trị chung.
            let stated = variants_label::stated(full, variant, &one.row.code).is_some();
            !chosen && !stated && !own.contains(&one.row.attribute_id)
        });
        for one in of(id).iter().chain(shared) {
            let (source, code) = (one.row.attribute_id, &one.row.code);
            keys.extend(indexed(one).into_iter().map(|value| (id, source, code.clone(), value)));
        }
    }
    keys
}

/// Giá trị ở dạng chỉ mục; rỗng với kiểu không lọc được.
fn indexed(full: &ValueFull) -> Vec<String> {
    let text = |value: &Value| value.as_str().map(str::to_owned);
    match full.kind {
        Kind::Text | Kind::Date => Vec::new(),
        Kind::Boolean => full.value.as_bool().iter().map(bool::to_string).collect(),
        Kind::Number => {
            let number = full.value.as_f64().and_then(Decimal::from_f64);
            number.map(Decimal::key).into_iter().collect()
        }
        Kind::Choice => text(&full.value).into_iter().collect(),
        Kind::Choices => full.value.as_array().into_iter().flatten().filter_map(text).collect(),
    }
}

/// Đưa chỉ mục về đúng `after` khi lệnh sửa đổi thứ lọc được.
pub(crate) async fn sync(
    transaction: &TenantTx,
    before: &ProductFull,
    after: &ProductFull,
) -> Result<(), Error> {
    if wanted(before) == wanted(after) {
        return Ok(());
    }
    let ids = before.variants.iter().chain(&after.variants).map(|variant| variant.row.id);
    write(transaction, ids.collect(), after).await
}

/// Dựng lại cả chỉ mục của `full`: sản phẩm mới, sản phẩm ra khỏi thùng rác.
pub(crate) async fn rebuild(transaction: &TenantTx, full: &ProductFull) -> Result<(), Error> {
    write(transaction, full.variants.iter().map(|variant| variant.row.id).collect(), full).await
}

async fn write(
    transaction: &TenantTx,
    variants: BTreeSet<Uuid>,
    full: &ProductFull,
) -> Result<(), Error> {
    if variants.is_empty() {
        return Ok(());
    }
    let mut wanted = wanted(full);
    if wanted.len() > ROWS_MAX {
        return Err(Error::validation(vec![FieldError::new(
            "values",
            "length",
            "make too many filter entries together with the variants (at most {max}); use fewer of either",
        )
        .with_param("max", ROWS_MAX)]));
    }
    // So với dòng đang có, không với bản trước: dòng thừa vì lý do nào cũng được dọn, và chỉ ghi phần khác nhau.
    let rows = transaction.find::<Facet>().filter(Facet::VARIANT_ID.is_in(variants)).all().await?;
    let mut extra = Vec::new();
    for row in rows {
        if !wanted.remove(&(row.variant_id, row.source_id, row.code, row.value)) {
            extra.push(row.id);
        }
    }
    if !extra.is_empty() {
        transaction.delete::<Facet>().filter(Facet::ID.is_in(extra)).exec().await?;
    }
    if wanted.is_empty() {
        return Ok(());
    }
    let rows = wanted.into_iter().map(|(variant_id, source_id, code, value)| Facet {
        id: Uuid::now_v7(),
        tenant_id: full.product.tenant_id,
        product_id: full.product.id,
        variant_id,
        source_id,
        code,
        value,
    });
    transaction.insert_many(rows).exec().await?;
    Ok(())
}

/// Xoá chỉ mục của các biến thể `ids` (sản phẩm bị xoá hẳn).
pub(crate) async fn erase(transaction: &TenantTx, ids: &[Uuid]) -> Result<(), Error> {
    for chunk in ids.chunks(VARIANTS_PER_QUERY) {
        let of_variants = Facet::VARIANT_ID.is_in(chunk.to_vec());
        transaction.delete::<Facet>().filter(of_variants).exec().await?;
    }
    Ok(())
}
