//! Ai đang gọi: một người tự tay làm, hay một AI / chương trình.
//!
//! Lệnh tới qua MCP là do một AI agent hay một chương trình MCP gửi, dù nó dùng phiên đăng nhập hay API key của một người. Core đánh dấu
//! việc đó (`Principal::via_mcp`) cho mọi tool, kể cả tool của core (`kernel.create_import`), và dấu đi theo job chạy sau; client không
//! khai hay bỏ được. Module không tự đổi loại bên gọi trong tool của mình nữa: hỏi các hàm này.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::event::Actor;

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

/// Người làm để ghi vào event, và qua đó vào nhật ký: như `Actor::from`, nhưng lệnh của một người đi qua MCP mang loại `agent`.
pub fn actor(principal: &Principal) -> Actor {
    let mut actor = Actor::from(principal);
    if principal.via_mcp() && kind(principal) == ActorKind::Agent {
        actor.kind = Some(ActorKind::Agent);
    }
    actor
}
