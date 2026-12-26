//! Thứ chương trình nhắm tới phải có thật và người soạn được thấy: hỏi `catalog`, trước mọi transaction ghi.

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use catalog::api::{MAX_IDS, PageKind, PageRef};
use uuid::Uuid;

use super::Target;
use super::input::ProgramInput;
use crate::service::PromotionService;

/// Ngôn ngữ để hỏi hàng nào đang hiện; hàng người soạn đọc được bằng quyền của họ thì ngôn ngữ nào cũng được.
const LOCALE: &str = "vi";

fn page(target: &Target) -> Option<PageRef> {
    PageKind::parse(&target.kind).map(|kind| PageRef { kind, id: target.id })
}

impl PromotionService {
    /// Lỗi 422 nêu từng ID không có, hay người gọi không được thấy ở nút `org`. Thứ `before` đã nhắm tới từ trước thì giữ được, dù nay không còn: sửa ngày của một chương trình
    /// không bắt dọn hàng cũ.
    pub(crate) async fn check_targets(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
        input: &ProgramInput,
        before: &BTreeSet<Target>,
    ) -> Result<(), Error> {
        let lists =
            [("include", &input.include), ("exclude", &input.exclude), ("gifts", &input.gifts)];
        let all = lists.iter().flat_map(|(_, targets)| targets.iter());
        let new: BTreeSet<&Target> = all.filter(|target| !before.contains(target)).collect();
        if new.is_empty() {
            return Ok(());
        }
        let mut known: BTreeSet<Target> = BTreeSet::new();
        // Biến thể thì hỏi sản phẩm của nó: được thấy sản phẩm là được nhắm tới biến thể.
        let variants: Vec<Uuid> =
            new.iter().filter(|one| one.kind == "variant").map(|one| one.id).collect();
        let mut owners: BTreeMap<Uuid, Uuid> = BTreeMap::new();
        for ids in variants.chunks(MAX_IDS) {
            let found = self.catalog.variants(tenant, ids, None).await?;
            owners.extend(found.into_iter().map(|info| (info.id, info.product_id)));
        }
        let products = owners.values().map(|id| PageRef { kind: PageKind::Product, id: *id });
        let pages: BTreeSet<PageRef> =
            new.iter().filter_map(|target| page(target)).chain(products).collect();
        let pages: Vec<PageRef> = pages.into_iter().collect();
        let mut seen: BTreeSet<PageRef> = BTreeSet::new();
        for pages in pages.chunks(MAX_IDS) {
            let unit = OrgId::from_uuid(org);
            let found = self.catalog.linkable_pages(tenant, principal, unit, LOCALE, pages).await?;
            seen.extend(found);
        }
        known.extend(
            new.iter()
                .filter(|target| page(target).is_some_and(|one| seen.contains(&one)))
                .map(|one| (*one).clone()),
        );
        for (variant, product) in owners {
            if seen.contains(&PageRef { kind: PageKind::Product, id: product }) {
                known.insert(Target { kind: "variant".to_owned(), id: variant });
            }
        }
        let mut problems = Vec::new();
        for (field, targets) in lists {
            for (at, target) in targets.iter().enumerate() {
                if new.contains(target) && !known.contains(target) {
                    problems.push(
                        FieldError::new(
                            format!("{field}.{at}.id"),
                            "not_found",
                            "is not a {kind} this unit can sell",
                        )
                        .with_param("kind", target.kind.clone()),
                    );
                }
            }
        }
        crate::text::finish(problems)
    }
}
