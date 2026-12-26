//! Ai đang gọi: một người tự tay làm, hay một AI / chương trình.
//!
//! Lệnh tới qua MCP là do một AI agent hay một chương trình MCP gửi, dù nó dùng phiên đăng nhập hay API key của một người. Core đánh dấu
//! việc đó (`Principal::via_mcp`) cho mọi tool, kể cả tool của core (`kernel.create_import`), và dấu đi theo job chạy sau; client không
//! khai hay bỏ được. Module không tự đổi loại bên gọi trong tool của mình nữa: hỏi các hàm này.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::event::Actor;
use uuid::Uuid;

/// Một người đang làm (đăng nhập, API key loại người, nhân viên hỗ trợ), không qua MCP? AI agent, tài khoản dịch vụ, app, SCIM, job hệ
/// thống thì không.
pub fn is_person(principal: &Principal) -> bool {
    matches!(kind(principal), ActorKind::Human | ActorKind::Support)
}

/// Loại bên gọi để ghi sổ của module và so "chính bên gọi này": người gọi qua MCP tính là `Agent`.
pub fn kind(principal: &Principal) -> ActorKind {
    match principal.actor_kind() {
        ActorKind::Human | ActorKind::Support if principal.via_mcp() => ActorKind::Agent,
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

/// Người đã làm việc gây ra event (người, API key, đường vào, loại), không kèm quyền nào: để module làm nốt việc theo sau, vd gỡ liên kết
/// file. Event của hệ thống ghi id rỗng (nil), vì `Principal` luôn cần một id người dùng.
///
/// Dấu MCP chỉ kernel đặt được lên `Principal`, nên lệnh của một người đi qua MCP mang loại `agent`: nhật ký của việc theo sau không nói
/// người đó tự tay làm. Đổi lại thành dấu thật khi core cho dựng `Principal` từ `Actor` (`docs/CORE-REQUESTS.md`).
pub fn doer(actor: &Actor) -> Principal {
    let mut principal =
        Principal::new(actor.user_id.unwrap_or_else(Uuid::nil), Vec::<String>::new())
            .with_access(actor.access);
    if let Some(key) = actor.api_key_id {
        principal = principal.via_api_key(key);
    }
    let person = matches!(actor.kind, None | Some(ActorKind::Human | ActorKind::Support));
    match actor.kind {
        _ if actor.via_mcp && person => principal.with_actor_kind(ActorKind::Agent),
        Some(kind) => principal.with_actor_kind(kind),
        None => principal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nguoi_lam_dung_lai_tu_event_giu_dau_mcp() {
        let person = Actor::user(Uuid::from_u128(1));
        assert!(is_person(&doer(&person)));
        let mut through_mcp = person;
        through_mcp.via_mcp = true;
        assert_eq!(doer(&through_mcp).user_id(), Uuid::from_u128(1));
        assert_eq!(doer(&through_mcp).actor_kind(), ActorKind::Agent);
        // Loại khác người thì giữ nguyên, có dấu hay không.
        through_mcp.kind = Some(ActorKind::Service);
        assert_eq!(doer(&through_mcp).actor_kind(), ActorKind::Service);
        assert!(doer(&Actor::system()).user_id().is_nil());
    }
}
