//! Ai đang gọi: một người tự tay làm, hay một AI / chương trình.
//!
//! Lệnh tới qua MCP là do một AI agent hay một chương trình MCP gửi, dù nó dùng phiên đăng nhập hay API key của một người. Core đánh dấu
//! việc đó (`Principal::via_mcp`) cho mọi tool, kể cả tool của core (`kernel.create_import`), và dấu đi theo job chạy sau; client không
//! khai hay bỏ được. Module không tự đổi loại bên gọi trong tool của mình nữa: hỏi các hàm này.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantId;
use uuid::Uuid;

/// Một người đang làm (đăng nhập, API key loại người, nhân viên hỗ trợ), không qua MCP? AI agent, tài khoản dịch vụ, app, SCIM, job hệ
/// thống thì không.
pub fn is_person(principal: &Principal) -> bool {
    matches!(kind(principal), ActorKind::Human | ActorKind::Support)
}

/// Loại bên gọi để ghi sổ của module và so "chính bên gọi này": người gọi qua MCP tính là `Agent`.
pub fn kind(principal: &Principal) -> ActorKind {
    marked(principal.actor_kind(), principal.via_mcp())
}

/// Như [`kind`], cho người làm ghi trong một event.
pub fn kind_of(actor: &Actor) -> ActorKind {
    marked(actor.kind.unwrap_or_default(), actor.via_mcp)
}

fn marked(kind: ActorKind, via_mcp: bool) -> ActorKind {
    match kind {
        ActorKind::Human | ActorKind::Support if via_mcp => ActorKind::Agent,
        kind => kind,
    }
}

/// Tài khoản của bên gọi khi đó là phiên đăng nhập của CHÍNH người ấy. API key (máy chủ website gọi hộ mọi khách), AI agent,
/// app và nhân viên nền tảng vào hộ thì `None`: gắn dữ liệu của khách vào chủ key là xuất nhầm, xoá nhầm dữ liệu người khác.
pub fn own_session(principal: &Principal) -> Option<Uuid> {
    let own = principal.actor_kind() == ActorKind::Human
        && principal.is_session()
        && principal.api_key_id().is_none()
        && principal.operator_from().is_none();
    own.then(|| principal.user_id())
}

/// Người đã làm việc gây ra event ở khách `tenant` (người, API key, đường vào, loại, dấu MCP), không kèm quyền nào: để module làm nốt việc
/// theo sau, vd gỡ liên kết file. Event của hệ thống hay của người không đăng nhập ghi id rỗng (nil), vì `Principal` luôn cần một id người dùng.
pub fn doer(actor: &Actor, tenant: TenantId) -> Principal {
    Principal::from_actor(actor, tenant).unwrap_or_else(|| {
        let nobody = Principal::new(Uuid::nil(), Vec::<String>::new()).with_access(actor.access);
        actor.kind.map_or(nobody.clone(), |kind| nobody.with_actor_kind(kind))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nguoi_lam_dung_lai_tu_event_giu_dau_mcp() {
        let tenant = TenantId::from_uuid(Uuid::from_u128(9));
        let person = Actor::user(Uuid::from_u128(1));
        assert!(is_person(&doer(&person, tenant)));
        let mut through_mcp = person;
        through_mcp.via_mcp = true;
        let again = doer(&through_mcp, tenant);
        assert_eq!((again.user_id(), again.via_mcp()), (Uuid::from_u128(1), true));
        assert_eq!((kind(&again), kind_of(&through_mcp)), (ActorKind::Agent, ActorKind::Agent));
        // Việc làm nốt ghi đúng người làm của event, không đổi gì.
        assert_eq!(Actor::from(&again), through_mcp);
        // Loại khác người thì giữ nguyên, có dấu hay không.
        through_mcp.kind = Some(ActorKind::Service);
        assert_eq!(kind(&doer(&through_mcp, tenant)), ActorKind::Service);
        assert_eq!(kind_of(&through_mcp), ActorKind::Service);
        assert!(doer(&Actor::system(), tenant).user_id().is_nil());
    }
}
