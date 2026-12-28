//! Đồ thử cho `PersonalData::people`: hỏi một module đang nêu ai, cho nó nghe tin một tài khoản bị xoá, và soát TỪNG cột giữ ID người (`person_marks!`).
//!
//! Hai cách sai mà đọc code khó thấy: thêm cột mà quên nêu (dữ liệu của người đã xoá tài khoản ở khách khác ở lại mãi), và nêu cột mà phần nhận tin không bỏ (người đó bị nêu lại mỗi đêm). Chỉ test dùng.

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::privacy::{PeoplePage, PersonalData, USER_DELETED};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::json;
use uuid::Uuid;

/// Những người `part` nêu ở khách `tenant`, đi từng trang nhỏ như lượt quét mỗi đêm.
pub async fn listed(part: &dyn PersonalData, tenant: &TenantContext) -> Result<Vec<Uuid>, Error> {
    let mut found = Vec::new();
    let mut page = PeoplePage::new(Uuid::nil(), 2);
    loop {
        let people = part.people(tenant, &page).await?;
        let Some(last) = people.last() else { return Ok(found) };
        page = page.next(*last);
        found.extend(people);
    }
}

/// Báo cho `part` rằng tài khoản `user` đã bị xoá, như event của module tài khoản.
pub async fn deleted(
    part: &dyn EventHandler,
    tenant: &TenantContext,
    user: Uuid,
) -> Result<(), Error> {
    let payload = json!({"before": {"id": user}, "after": null});
    part.handle(&Delivered::new(tenant.clone(), "auth", USER_DELETED, payload)).await
}

/// Vừa tách `gone` khỏi `stays`, `user` có dấu ở cả hai: mỗi khách nêu người ở dữ liệu của mình. Tài khoản đó không còn với `gone` thì `gone` bỏ dấu và thôi nêu, `stays` không đổi.
///
/// # Panics
///
/// Khi module nêu sai.
pub async fn parted<P: PersonalData + EventHandler>(
    part: &P,
    (stays, gone): (&TenantContext, &TenantContext),
    user: Uuid,
) -> Result<(), Error> {
    for (tenant, place) in [(gone, "khách mới"), (stays, "khách cũ")] {
        assert!(listed(part, tenant).await?.contains(&user), "{place} phải nêu người còn dấu ở đó");
    }
    deleted(part, gone, user).await?;
    assert!(!listed(part, gone).await?.contains(&user), "khách mới còn nêu người đã xoá");
    assert!(listed(part, stays).await?.contains(&user), "xoá ở khách mới đụng tới khách cũ");
    Ok(())
}

/// Đã gộp về `tenant`: vẫn nêu `user` ở dữ liệu của mình, và bỏ dấu một lần là hết, kể cả ở dữ liệu vừa sang.
///
/// # Panics
///
/// Khi module nêu sai.
pub async fn joined<P: PersonalData + EventHandler>(
    part: &P,
    tenant: &TenantContext,
    user: Uuid,
) -> Result<(), Error> {
    assert!(listed(part, tenant).await?.contains(&user), "gộp về thì mất dấu người");
    deleted(part, tenant, user).await?;
    assert!(!listed(part, tenant).await?.contains(&user), "còn nêu người đã xoá sau khi gộp");
    Ok(())
}

/// Soát từng cột: bỏ hết dấu đang có, đặt một ID mới vào đúng một dòng của cột, module phải nêu đúng ID đó, và thôi nêu sau khi nghe tin tài khoản bị xoá.
///
/// `$part`: cài cả `PersonalData` lẫn `EventHandler`. Mỗi cột một mục `Bảng[KHOÁ_CHÍNH] CỘT`; dấu chỉ có trong thùng rác thì `Bảng.only_deleted[KHOÁ_CHÍNH] CỘT`. Bảng phải có sẵn ít nhất một dòng hợp.
#[macro_export]
macro_rules! person_marks {
    ($part:expr, $tenant:expr, [$($row:ident $(.$scope:ident)? [$key:ident] $column:ident),+ $(,)?]) => {{
        use autoxide_kernel::db::Queries as _;
        let (part, tenant) = (&$part, &$tenant);
        for user in $crate::people_check::listed(part, tenant).await.unwrap() {
            $crate::people_check::deleted(part, tenant, user).await.unwrap();
        }
        assert!($crate::people_check::listed(part, tenant).await.unwrap().is_empty(), "còn nêu người đã xoá");
        $({
            let name = concat!(stringify!($row), $(".", stringify!($scope),)? "::", stringify!($column));
            let user = ::uuid::Uuid::now_v7();
            let write = tenant.db().begin_write().await.unwrap();
            let row = write.find::<$row>()$(.$scope())?.order_asc($row::$key).limit(1);
            let row = row.select(($row::$key,)).all().await.unwrap();
            let (key,) = row.into_iter().next().unwrap_or_else(|| panic!("{name}: kịch bản chưa có dòng nào"));
            let update = write.update::<$row>()$(.$scope())?.set($row::$column, user.into());
            assert_eq!(update.filter($row::$key.eq(key)).exec().await.unwrap(), 1, "{name}");
            write.commit().await.unwrap();
            assert_eq!($crate::people_check::listed(part, tenant).await.unwrap(), [user], "{name}: không được nêu");
            $crate::people_check::deleted(part, tenant, user).await.unwrap();
            assert!($crate::people_check::listed(part, tenant).await.unwrap().is_empty(), "{name}: còn nêu sau khi xoá");
        })+
    }};
}
