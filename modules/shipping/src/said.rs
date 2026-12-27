//! Bước của kiện như nhân viên, hay một dòng của file nhập, nói ra: kiểm từng trường trước khi thành [`Step`].

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::time::Timestamp;

use crate::api::ParcelStatus as Status;
use crate::moves::{AHEAD, Step};
use crate::steps;
use crate::text::{self, NOTE_MAX};

/// Lệnh của nhân viên, như họ gõ.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Said {
    pub status: String,
    pub at: Option<Timestamp>,
    pub reason: Option<String>,
    pub note: Option<String>,
    pub collected_minor: Option<i64>,
    pub restock: Option<bool>,
}

/// Kiểm một lệnh của nhân viên; file nhập dùng chung. `now`: lúc họ gửi.
pub(crate) fn check_said(said: &Said, now: Timestamp) -> Result<Step, Error> {
    let mut problems = Vec::new();
    let allowed = [
        Status::Ready,
        Status::PickedUp,
        Status::InTransit,
        Status::Delivered,
        Status::Failed,
        Status::Returning,
        Status::Returned,
        Status::Lost,
    ];
    let to = Status::parse(&said.status).filter(|to| allowed.contains(to));
    if to.is_none() {
        let choices = allowed.map(Status::as_str);
        text::choice("status", &said.status, &choices, &mut problems);
    }
    let to = to.unwrap_or(Status::Waiting);
    let at = said.at.unwrap_or(now);
    if at > now + AHEAD {
        problems.push(FieldError::new("at", "future", "must not be in the future"));
    }
    let reason = said.reason.as_deref().map(str::trim).filter(|reason| !reason.is_empty());
    match (to, reason) {
        (Status::Failed, None) => problems.push(FieldError::new(
            "reason",
            "required",
            "is required when a delivery failed",
        )),
        (Status::Failed, Some(reason)) => {
            text::choice("reason", reason, steps::REASONS, &mut problems);
        }
        (_, Some(_)) => problems.push(FieldError::new(
            "reason",
            "only_failed",
            "is only for a delivery that failed",
        )),
        (_, None) => {}
    }
    let note = text::note("note", said.note.as_deref(), NOTE_MAX, &mut problems);
    text::optional_range(
        "collected_minor",
        said.collected_minor,
        0,
        text::AMOUNT_MAX,
        &mut problems,
    );
    if said.collected_minor.is_some() && to != Status::Delivered {
        problems.push(FieldError::new(
            "collected_minor",
            "only_delivered",
            "is only for a parcel that was delivered",
        ));
    }
    match (to, said.restock) {
        (Status::Returned | Status::Lost, None) => problems.push(FieldError::new(
            "restock",
            "required",
            "is required when the goods came back or are lost: whether they can be sold again",
        )),
        (Status::Lost, Some(true)) => problems.push(FieldError::new(
            "restock",
            "lost",
            "must be `false`: goods that are lost cannot be sold again",
        )),
        (Status::Returned | Status::Lost, Some(_)) | (_, None) => {}
        (_, Some(_)) => problems.push(FieldError::new(
            "restock",
            "only_returned",
            "is only for goods that came back or are lost",
        )),
    }
    text::finish(problems)?;
    Ok(Step {
        reason: reason.map(str::to_owned),
        note,
        collected_minor: said.collected_minor,
        restock: said.restock,
        strict: true,
        ..Step::new(to, at.min(now))
    })
}
