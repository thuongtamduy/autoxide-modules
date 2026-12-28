//! Điều đã công bố với hội viên. Sửa chương trình không được ảnh hưởng quyền lợi của người đã tham gia (NĐ 81/2018/NĐ-CP Điều 18 khoản 3), và không được dừng sớm trừ vài trường
//! hợp (Điều 22). Quy tắc mới bắt đầu ngay ngày mai được, nên chỉ cấm sửa quy tắc đang chạy là chưa đủ: bộ mới mà lấy bớt điều bộ trước đã hứa thì bị từ chối, trừ khi người soạn
//! nói rõ vì sao luật cho phép; lý do đó nằm lại ở bộ quy tắc.
//!
//! Hai loại lời hứa: trong thời gian bộ trước đã công bố thì mọi quyền lợi của nó; sau ngày đó thì chỉ còn việc điểm đã có vẫn dùng được như cũ
//! (hạng thì không: `tier_until` là hạn trong chương trình đó).

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::time::Date;
use uuid::Uuid;

use super::entity::{Tier, Version};
use super::program::{Rules, tiers_of};

/// Điều giữ cho điểm đã có, kể cả sau ngày kết thúc bộ trước đã công bố.
const LASTING: [&str; 3] = ["currency", "min_redeem_points", "max_redeem_percent"];

/// Các trường của `after` (bộ đứng ngay sau `before`) lấy bớt điều `before` đã hứa.
pub(super) fn taken_away(before: &Rules, after: &Rules) -> Vec<String> {
    let (was, now) = (&before.version, &after.version);
    let mut found = Vec::new();
    let mut worse = |yes: bool, field: &str| {
        if yes && !found.iter().any(|known| known == field) {
            found.push(field.to_owned());
        }
    };
    // Điểm đã có: dùng được với tiền tệ nào, từ bao nhiêu điểm, tới bao nhiêu phần đơn.
    worse(now.currency != was.currency, "currency");
    worse(now.min_redeem_points > was.min_redeem_points, "min_redeem_points");
    worse(now.max_redeem_percent < was.max_redeem_percent, "max_redeem_percent");
    if now.starts_on > was.ends_on {
        return found;
    }
    worse(now.ends_on < was.ends_on, "ends_on");
    // So phân số bằng nhân chéo: không chia, không làm tròn.
    let rate = |points: i64, other: i64| i128::from(points) * i128::from(other);
    let slower =
        rate(now.earn_points, was.earn_per_minor) < rate(was.earn_points, now.earn_per_minor);
    worse(slower, "earn_points");
    worse(now.point_value_minor < was.point_value_minor, "point_value_minor");
    let months = |months: Option<i32>| months.unwrap_or(i32::MAX);
    worse(months(now.expiry_months) < months(was.expiry_months), "expiry_months");
    worse(now.tier_basis != was.tier_basis, "tier_basis");
    worse(now.tier_months < was.tier_months, "tier_months");
    worse(now.tier_keep_months < was.tier_keep_months, "tier_keep_months");
    for old in &before.tiers {
        let Some(at) = after.tiers.iter().position(|tier| tier.tier_id == old.tier_id) else {
            worse(true, "tiers");
            continue;
        };
        let tier = &after.tiers[at];
        worse(tier.threshold > old.threshold, &format!("tiers.{at}.threshold"));
        less(old, tier, at, &mut worse);
        // Chữ thì không so được, trừ khi bỏ trống hẳn.
        let silent = old.benefits.is_some() && tier.benefits.is_none();
        worse(silent, &format!("tiers.{at}.benefits"));
    }
    // Người ở một mức chi tiêu có thể rơi vào hạng KHÁC hạng cũ (chen thêm hạng ở giữa): so theo từng mức mà hạng đổi, ở bộ này hay bộ kia.
    for amount in before.tiers.iter().chain(&after.tiers).map(|tier| tier.threshold) {
        let old = reached(&before.tiers, amount);
        // Hạng cũ bị bỏ hẳn thì đã báo ở trên.
        let kept = old.filter(|(_, old)| after.tier(Some(old.tier_id)).is_some());
        if let (Some((_, old)), Some((at, tier))) = (kept, reached(&after.tiers, amount)) {
            less(old, tier, at, &mut worse);
        }
    }
    found
}

/// Hạng `tier` (thứ `at` trong bộ mới) cho ít hơn hạng `old` ở điểm nào.
fn less(old: &Tier, tier: &Tier, at: usize, worse: &mut impl FnMut(bool, &str)) {
    worse(tier.earn_percent < old.earn_percent, &format!("tiers.{at}.earn_percent"));
    // Bảng giá khác thì không biết có đắt hơn không; bỏ hẳn thì chắc chắn là mất.
    let lost = old.price_list_id.is_some() && tier.price_list_id.is_none();
    worse(lost, &format!("tiers.{at}.price_list_id"));
}

/// Hạng cao nhất mà mức `amount` đạt được, và chỗ của nó.
fn reached(tiers: &[Tier], amount: i64) -> Option<(usize, &Tier)> {
    let within = tiers.iter().enumerate().filter(|(_, tier)| tier.threshold <= amount);
    within.max_by_key(|(_, tier)| tier.threshold)
}

/// Mọi bộ quy tắc từ bộ đang chạy trở đi, theo ngày bắt đầu.
async fn ahead(transaction: &TenantTx, today: Date) -> Result<Vec<Rules>, Error> {
    let current = transaction.find::<Version>().filter(Version::STARTS_ON.lte(today));
    let mut versions = current.order_desc(Version::STARTS_ON).limit(1).all().await?;
    let planned = transaction.find::<Version>().filter(Version::STARTS_ON.gt(today));
    versions.extend(planned.order_asc(Version::STARTS_ON).all().await?);
    let ids: Vec<Uuid> = versions.iter().map(|version| version.id).collect();
    let mut tiers = tiers_of(transaction, &ids).await?;
    let with_tiers =
        |version: Version| Rules { tiers: tiers.remove(&version.id).unwrap_or_default(), version };
    Ok(versions.into_iter().map(with_tiers).collect())
}

/// Điều bộ thứ `at` lấy bớt của bộ ngay trước nó.
fn taken_at(all: &[Rules], at: usize) -> Vec<String> {
    at.checked_sub(1).map_or_else(Vec::new, |before| taken_away(&all[before], &all[at]))
}

/// Bộ `changed` sắp được ghi thay cho bộ `id` (`None`: bộ `id` sắp bị xoá): mọi bộ còn lại có giữ lời bộ đứng trước nó không. Lý do đã ghi ở một bộ
/// khác chỉ nói về những điều bộ đó ĐANG lấy bớt: lệnh này làm nó lấy thêm điều khác thì cũng từ chối. Trả `changed` với lý do chỉ khi lý do đó cần.
pub(super) async fn keep(
    transaction: &TenantTx,
    today: Date,
    id: Uuid,
    changed: Option<Rules>,
) -> Result<Option<Rules>, Error> {
    let mut all = ahead(transaction, today).await?;
    let explained: HashMap<Uuid, (Vec<String>, Rules)> = (1..all.len())
        .filter(|at| all[*at].version.worse_reason.is_some())
        .map(|at| (all[at].version.id, (taken_at(&all, at), all[at - 1].clone())))
        .collect();
    all.retain(|one| one.version.id != id);
    if let Some(changed) = changed {
        let at = all.partition_point(|one| one.version.starts_on < changed.version.starts_on);
        all.insert(at, changed);
    }
    let mut kept = None;
    for at in 0..all.len() {
        let (taken, version) = (taken_at(&all, at), &all[at].version);
        if version.id != id {
            let told = explained.get(&version.id).is_some_and(|(fields, before)| {
                // Bộ đứng trước giờ hứa nhiều hơn ở đúng điều đó thì phần mất cũng lớn hơn lý do đã nói. Hạng so theo nhóm: chỗ của một hạng ở hai bộ có thể khác nhau.
                let grown = taken_away(&all[at.saturating_sub(1)], before);
                let group = |field: &str| field.split('.').next().unwrap_or_default().to_owned();
                let grown: BTreeSet<String> = grown.iter().map(|field| group(field)).collect();
                // Bộ trước nay kéo dài hơn thì những điều chỉ được giữ trong thời gian của nó cũng mất lâu hơn.
                let longer = grown.contains("ends_on");
                let more = |field: &String| {
                    grown.contains(&group(field)) || (longer && !LASTING.contains(&field.as_str()))
                };
                taken.iter().all(|field| fields.contains(field) && !more(field))
            });
            if !taken.is_empty() && !told {
                return Err(next_worse(version.starts_on));
            }
        } else {
            if !taken.is_empty() && version.worse_reason.is_none() {
                return Err(worse(taken));
            }
            let mut rules = all[at].clone();
            rules.version.worse_reason = rules.version.worse_reason.filter(|_| !taken.is_empty());
            kept = Some(rules);
        }
    }
    Ok(kept)
}

fn worse(fields: Vec<String>) -> Error {
    let problem = |field: String| {
        FieldError::new(
            field,
            "worse",
            "takes away something the rules before promised to members: the law protects those who joined already (Decree \
             81/2018/ND-CP, Articles 18 and 22). When it allows this change, say why in `worse_reason`",
        )
    };
    Error::validation(fields.into_iter().map(problem).collect())
}

fn next_worse(day: Date) -> Error {
    Error::conflict(
        "customers.loyalty_next_rules_worse",
        "The rules that start on {day} would then take away something the rules before them promise to members, and their `worse_reason` \
         does not cover it. Delete those first, make this change, then add them again with a `worse_reason` that does.",
    )
    .with_param("day", day.format("%Y-%m-%d"))
}
