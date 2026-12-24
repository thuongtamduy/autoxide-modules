//! Cây danh mục: khoá, đi lên, đi xuống. Đổi cây chạy lần lượt trong một khách (khoá theo tên), nên hai lần chuyển cùng lúc
//! không cùng qua được khâu chặn vòng.

use std::collections::{HashMap, HashSet};

use autoxide_kernel::db::{AcceptedBy, Queries, Tenant, TenantTx};
use autoxide_kernel::error::Error;
use uuid::Uuid;

use crate::entity::Category;

/// Số cấp tối đa (gốc là cấp 1).
pub(crate) const MAX_DEPTH: usize = 5;
/// Số cấp tối đa khi ĐỌC. Sâu hơn trần lúc ghi: gộp hai khách có thể nối hai cây lại (nhánh thêm cấp dưới bản chép, khách kia dời bản gốc xuống
/// sâu), và cắt ngang thì danh mục mất trang còn quy tắc bán ở trên cùng thôi áp dụng. Chỉ để dừng khi dữ liệu hỏng thành vòng.
pub(crate) const READ_DEPTH: usize = 50;
/// Số danh mục tối đa của một cây con khi lọc: trần số tham số của câu truy vấn.
const SUBTREE_MAX: usize = 5_000;

pub(crate) async fn lock(transaction: &TenantTx) -> Result<(), Error> {
    transaction.lock_key("catalog.category_tree").await
}

/// Mọi danh mục trong `starts` cùng danh mục cha, ông… của chúng, theo ID. Một truy vấn mỗi cấp, tối đa [`READ_DEPTH`]: vòng (dữ
/// liệu hỏng) không lặp mãi.
pub(crate) async fn with_ancestors<D: Queries + Sync>(
    db: &D,
    starts: impl IntoIterator<Item = Uuid>,
) -> Result<HashMap<Uuid, Category>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let mut found: HashMap<Uuid, Category> = HashMap::new();
    let mut wanted: HashSet<Uuid> = starts.into_iter().collect();
    for _ in 0..=READ_DEPTH {
        if wanted.is_empty() {
            break;
        }
        let level = db.find::<Category>().filter(Category::ID.is_in(wanted)).all().await?;
        let parents: Vec<Uuid> = level.iter().filter_map(|row| row.parent_id).collect();
        found.extend(level.into_iter().map(|row| (row.id, row)));
        wanted = parents.into_iter().filter(|id| !found.contains_key(id)).collect();
    }
    Ok(found)
}

/// Từ gốc xuống `id` (gồm `id`), trong `known` của [`with_ancestors`]. `None`: `id` không có, hay cây đứt (danh mục cha đã không
/// còn: sau khi tách khách, `relocation.rs`).
pub(crate) fn path(known: &HashMap<Uuid, Category>, id: Uuid) -> Option<Vec<&Category>> {
    let mut path = Vec::new();
    let mut next = Some(id);
    while let Some(id) = next {
        if path.len() > READ_DEPTH {
            return None;
        }
        let row = known.get(&id)?;
        path.push(row);
        next = row.parent_id;
    }
    path.reverse();
    Some(path)
}

/// `root` và mọi danh mục dưới nó; `visible_only`: bỏ nhánh bị ẩn. Danh mục cũ trước khi vượt trần.
pub(crate) async fn subtree<D: Queries + Sync>(
    db: &D,
    root: Uuid,
    visible_only: bool,
) -> Result<Vec<Uuid>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    below(db, vec![root], visible_only).await
}

/// Các danh mục `roots` và mọi danh mục dưới chúng, kể cả đang ẩn. Một truy vấn mỗi cấp, dù bao nhiêu gốc.
pub(crate) async fn forest<D: Queries + Sync>(db: &D, roots: &[Uuid]) -> Result<Vec<Uuid>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    below(db, roots.to_vec(), false).await
}

async fn below<D: Queries + Sync>(
    db: &D,
    roots: Vec<Uuid>,
    visible_only: bool,
) -> Result<Vec<Uuid>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let mut found = roots;
    for level in levels(db, &found.clone(), visible_only).await? {
        found.extend(level);
    }
    if found.len() > SUBTREE_MAX {
        tracing::warn!(limit = SUBTREE_MAX, category_id = ?found.first(), "category tree too large; some are left out");
        found.truncate(SUBTREE_MAX);
    }
    Ok(found)
}

/// Số cấp của nhánh gốc ở `id` (chỉ `id` là 1).
pub(crate) async fn height(transaction: &TenantTx, id: Uuid) -> Result<usize, Error> {
    Ok(1 + levels(transaction, &[id], false).await?.len())
}

/// Các cấp dưới `roots`, gần trước.
async fn levels<D: Queries + Sync>(
    db: &D,
    roots: &[Uuid],
    visible_only: bool,
) -> Result<Vec<Vec<Uuid>>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let mut levels: Vec<Vec<Uuid>> = Vec::new();
    let mut seen: HashSet<Uuid> = roots.iter().copied().collect();
    let mut parents: Vec<Option<Uuid>> = roots.iter().copied().map(Some).collect();
    for _ in 0..READ_DEPTH {
        let mut find = db.find::<Category>().filter(Category::PARENT_ID.is_in(parents));
        if visible_only {
            find = find.filter(Category::VISIBLE.eq(true));
        }
        let children = find.select((Category::ID,)).all().await?;
        let mut level: Vec<Uuid> =
            children.into_iter().map(|(id,)| id).filter(|id| seen.insert(*id)).collect();
        if level.is_empty() {
            break;
        }
        level.sort_unstable();
        parents = level.iter().copied().map(Some).collect();
        levels.push(level);
        if seen.len() > SUBTREE_MAX {
            break;
        }
    }
    Ok(levels)
}
