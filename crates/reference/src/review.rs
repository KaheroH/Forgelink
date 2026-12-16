//! Reviewed items: "I've looked at this, hide it until <date>".
//!
//! Pure rules, like `next_steps`. A review remembers what the item looked like when it was
//! made, so something worth another look brings it back early: a new TODO, a pipeline that
//! went red, or any update on the forge after the review.

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

use crate::model::{PipelineState, WorkItem};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Review {
    /// Hidden until this day begins.
    pub until: NaiveDate,
    pub at: DateTime<Utc>,
    /// The TODO pending when it was reviewed. A different one brings the item back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub todo: Option<String>,
    #[serde(default)]
    pub pipeline_failed: bool,
}

impl Review {
    pub fn of(item: &WorkItem, until: NaiveDate, at: DateTime<Utc>) -> Review {
        Review {
            until,
            at,
            todo: item.todo.as_ref().map(|t| t.id.clone()),
            pipeline_failed: pipeline_failed(item),
        }
    }

    /// Why the review no longer hides `item`, or `None` while it still does.
    pub fn lapsed(&self, item: &WorkItem, today: NaiveDate) -> Option<&'static str> {
        if today >= self.until {
            return Some("its date arrived");
        }
        if let Some(todo) = &item.todo
            && self.todo.as_ref() != Some(&todo.id)
        {
            return Some("a new TODO arrived");
        }
        if pipeline_failed(item) && !self.pipeline_failed {
            return Some("its pipeline failed");
        }
        if item.updated_at > self.at {
            return Some("it was updated");
        }
        None
    }
}

fn pipeline_failed(item: &WorkItem) -> bool {
    item.mr
        .as_ref()
        .is_some_and(|mr| mr.pipeline == Some(PipelineState::Failed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MrStatus, TodoInfo, TodoReason, sample};
    use chrono::Duration;

    fn today() -> NaiveDate {
        "2026-12-08".parse().unwrap()
    }

    fn reviewed(item: &WorkItem) -> Review {
        Review::of(
            item,
            today().succ_opt().unwrap(),
            item.updated_at + Duration::minutes(1),
        )
    }

    #[test]
    fn hides_until_its_date() {
        let item = sample("u");
        let review = reviewed(&item);
        assert_eq!(review.lapsed(&item, today()), None);
        assert!(review.lapsed(&item, review.until).is_some());
    }

    #[test]
    fn a_new_todo_brings_it_back_but_the_one_it_had_does_not() {
        let mut item = sample("u");
        let todo = |id: &str| TodoInfo {
            id: id.into(),
            reason: TodoReason::Mentioned,
        };
        item.todo = Some(todo("1"));
        let review = reviewed(&item);
        assert_eq!(review.lapsed(&item, today()), None);
        item.todo = Some(todo("2"));
        assert_eq!(review.lapsed(&item, today()), Some("a new TODO arrived"));
    }

    #[test]
    fn a_pipeline_turning_red_brings_it_back() {
        let mut item = sample("u");
        item.mr = Some(MrStatus {
            pipeline: Some(PipelineState::Running),
            ..MrStatus::default()
        });
        let review = reviewed(&item);
        item.mr.as_mut().unwrap().pipeline = Some(PipelineState::Failed);
        assert_eq!(review.lapsed(&item, today()), Some("its pipeline failed"));
    }

    #[test]
    fn any_update_after_the_review_brings_it_back() {
        let mut item = sample("u");
        let review = reviewed(&item);
        item.updated_at = review.at + Duration::seconds(1);
        assert_eq!(review.lapsed(&item, today()), Some("it was updated"));
    }
}
