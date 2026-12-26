//! The contract of `moderation` for other modules. There is nothing to call here: everything goes through the contract of the core,
//! `autoxide_kernel::unstable::content`.
//!
//! - A module that takes text or pictures from people declares its fields in its manifest (`unstable.content(…)`) and contributes a
//!   `ContentSource`; this module reads them all through `Contents`, whatever the start order.
//! - A module that wants to know what a text seems to be before it saves it asks `dyn ContentChecker`, which this module publishes.
//!
//! What this scanner does with a declaration:
//!
//! - Kinds that belong to a person (`owned`) or hold personal data (`personal_with`) are not read at all, nor is any `personal` field.
//! - It only warns: it never tells the owning module to hide or stop anything (`ContentSource::concluded` is not called).
//! - It keeps ids and fingerprints, never the text: names and excerpts are read again each time someone looks, so what the module no longer
//!   gives out is gone here too.

/// The word for `ContentKind::topics` that asks for goods the law bans or restricts. A kind that names no topic is looked through for them
/// too; one that names only words this scanner does not know, for the words the shop added without a group.
pub const GOODS: &str = "goods";
