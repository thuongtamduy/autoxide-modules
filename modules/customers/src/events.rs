//! Event module phát, ghi CÙNG transaction với thay đổi nó kể. Chỉ ID, mã và TÊN trường đã đổi: event đi vào nhật ký và webhook, nên không bao
//! giờ mang tên, email, số điện thoại, địa chỉ hay chữ của ghi chú.

use autoxide_kernel::event::{Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Date;
use serde::Serialize;
use uuid::Uuid;

/// Khai một kiểu payload và tên event của nó.
macro_rules! event {
    ($(#[$doc:meta])* $name:ident, $event:literal, { $($(#[$field_doc:meta])* $field:ident: $kind:ty,)* }) => {
        $(#[$doc])*
        #[derive(Debug, Serialize, Schema)]
        pub(crate) struct $name {
            $($(#[$field_doc])* pub $field: $kind,)*
        }

        impl Event for $name {
            const NAME: &'static str = $event;
        }
    };
}

event!(
    /// Payload of `customers.customer_created`.
    CustomerCreated, "customers.customer_created", {
        /// Unit of the organization tree in charge of the customer.
        org_id: Uuid,
        customer_id: Uuid,
        /// `self` (the buyer) or `staff`.
        source: String,
    }
);
event!(
    /// Payload of `customers.customer_updated`.
    CustomerUpdated, "customers.customer_updated", {
        org_id: Uuid,
        customer_id: Uuid,
        /// Names of the fields that changed, never their values: `name`, `email`, `status`, `group_id`, `addresses`…
        fields: Vec<String>,
    }
);
event!(
    /// Payload of `customers.customer_merged`: every record elsewhere about `merged_id` is now about `customer_id`.
    CustomerMerged, "customers.customer_merged", {
        /// Unit of the customer that stays.
        org_id: Uuid,
        /// The customer that stays.
        customer_id: Uuid,
        /// The customer that is gone.
        merged_id: Uuid,
    }
);
event!(
    /// Payload of `customers.customer_deleted`.
    CustomerDeleted, "customers.customer_deleted", {
        org_id: Uuid,
        customer_id: Uuid,
        /// The person asked for their data to be erased, or deleted their account; `false`: staff deleted the record.
        erased: bool,
        /// Customers merged into this one before. Records elsewhere may still name them: `customers.customer_merged` can arrive after this event.
        merged_ids: Vec<Uuid>,
    }
);
event!(
    /// Payload of `customers.customers_imported`: one event for one part of a file.
    CustomersImported, "customers.customers_imported", {
        org_id: Uuid,
        /// Customers added.
        added: u64,
    }
);
event!(
    /// Payload of `customers.group_changed`.
    GroupChanged, "customers.group_changed", {
        org_id: Uuid,
        group_id: Uuid,
        /// `created`, `updated` or `deleted`.
        change: String,
        /// The price list its members buy from, after the change.
        price_list_id: Option<Uuid>,
    }
);
event!(
    /// Payload of `customers.group_members_changed`.
    GroupMembersChanged, "customers.group_members_changed", {
        org_id: Uuid,
        group_id: Uuid,
        /// Customers put in the group now (at most 500).
        added: Vec<Uuid>,
        /// Customers taken out of it now (at most 500).
        removed: Vec<Uuid>,
    }
);
event!(
    /// Payload of `customers.label_changed`.
    LabelChanged, "customers.label_changed", {
        org_id: Uuid,
        label_id: Uuid,
        /// `created`, `updated` or `deleted`.
        change: String,
    }
);
event!(
    /// Payload of `customers.label_members_changed`.
    LabelMembersChanged, "customers.label_members_changed", {
        org_id: Uuid,
        label_id: Uuid,
        /// Customers that got the label now (at most 500).
        added: Vec<Uuid>,
        /// Customers that lost it now (at most 500).
        removed: Vec<Uuid>,
    }
);
event!(
    /// Payload of `customers.note_changed`: never the text.
    NoteChanged, "customers.note_changed", {
        org_id: Uuid,
        customer_id: Uuid,
        note_id: Uuid,
        /// `created`, `updated` or `deleted`.
        change: String,
    }
);

event!(
    /// Payload of `customers.loyalty_changed`.
    LoyaltyChanged, "customers.loyalty_changed", {
        /// The root unit: the programme is one for the whole tenant.
        org_id: Uuid,
        /// The rules of the loyalty programme that changed.
        version_id: Uuid,
        /// `created`, `updated` or `deleted`.
        change: String,
        /// The first day they hold.
        starts_on: Date,
    }
);
event!(
    /// Payload of `customers.member_changed`.
    MemberChanged, "customers.member_changed", {
        org_id: Uuid,
        customer_id: Uuid,
        /// `joined` or `left`.
        change: String,
    }
);
event!(
    /// Payload of `customers.points_changed`: one event for one change of the balance.
    PointsChanged, "customers.points_changed", {
        org_id: Uuid,
        customer_id: Uuid,
        /// Added to the balance; negative when taken.
        points: i64,
        /// The balance after it; below 0 when the customer owes points.
        balance: i64,
        /// The order it is about, if one.
        order_id: Option<Uuid>,
    }
);
event!(
    /// Payload of `customers.tier_changed`.
    TierChanged, "customers.tier_changed", {
        org_id: Uuid,
        customer_id: Uuid,
        from_tier_id: Option<Uuid>,
        /// `null`: no tier any more.
        to_tier_id: Option<Uuid>,
        /// The new one is higher.
        up: bool,
        /// `reached`, `not_kept`, `staff`, `merged`, `removed` or `left`.
        cause: String,
    }
);

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<CustomerCreated>("A customer was added.").about_unit(),
        EventInfo::of::<CustomerUpdated>(
            "A customer was changed: the names of the changed fields, never their values.",
        )
        .about_unit(),
        EventInfo::of::<CustomerMerged>("Two records of one customer were merged.").about_unit(),
        EventInfo::of::<CustomerDeleted>("A customer was deleted for good.").about_unit(),
        EventInfo::of::<CustomersImported>("Customers were added from a file.").about_unit(),
        EventInfo::of::<GroupChanged>("A customer group was created, changed or deleted.")
            .about_unit(),
        EventInfo::of::<GroupMembersChanged>("Customers were put in a group or taken out of it.")
            .about_unit(),
        EventInfo::of::<LabelChanged>("A customer label was created, changed or deleted.")
            .about_unit(),
        EventInfo::of::<LabelMembersChanged>("A label was put on customers or taken off them.")
            .about_unit(),
        EventInfo::of::<NoteChanged>(
            "An internal note about a customer was written, changed or deleted.",
        )
        .about_unit(),
        EventInfo::of::<LoyaltyChanged>(
            "Rules of the loyalty programme were written, changed or deleted.",
        )
        .about_unit(),
        EventInfo::of::<MemberChanged>("A customer joined or left the loyalty programme.")
            .about_unit(),
        EventInfo::of::<PointsChanged>("The points of a customer changed.").about_unit(),
        EventInfo::of::<TierChanged>("A customer reached, lost or was given a tier.").about_unit(),
    ]
}

pub(crate) fn customer_subject(id: Uuid) -> Option<String> {
    Some(format!("customers.customer:{id}"))
}

pub(crate) fn group_subject(id: Uuid) -> Option<String> {
    Some(format!("customers.group:{id}"))
}

pub(crate) fn version_subject(id: Uuid) -> Option<String> {
    Some(format!("customers.loyalty_version:{id}"))
}

pub(crate) fn label_subject(id: Uuid) -> Option<String> {
    Some(format!("customers.label:{id}"))
}
