//! Reviewed items: "I've looked at this, hide it until <date>".
//!
//! Pure rules, like `next_steps`. A review remembers what the item looked like when it was
//! made, so something worth another look brings it back early: a pipeline that went red, or
//! any update on the forge after the review.

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

use crate::model::{PipelineState, WorkItem};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Review {
    /// Hidden until this day begins.
    pub until: NaiveDate,
    pub at: DateTime<Utc>,
    #[serde(default)]
    pub pipeline_failed: bool,
}

impl Review {
    pub fn of(item: &WorkItem, until: NaiveDate, at: DateTime<Utc>) -> Review {
        Review {
            until,
            at,
            pipeline_failed: pipeline_failed(item),
        }
    }

    /// Why the review no longer hides `item`, or `None` while it still does.
    pub fn lapsed(&self, item: &WorkItem, today: NaiveDate) -> Option<&'static str> {
        if today >= self.until {
            return Some("its date arrived");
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
    use crate::model::{MrStatus, sample};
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

    /// State files written before the TODO integration went away still carry `todo`.
    #[test]
    fn an_old_review_with_a_todo_still_loads() {
        let old = "until = \"2026-12-09\"\nat = \"2026-12-08T10:00:00Z\"\ntodo = \"7\"\n";
        let review: Review = toml::from_str(old).unwrap();
        assert_eq!(review.until, today().succ_opt().unwrap());
    }

    #[test]
    fn any_update_after_the_review_brings_it_back() {
        let mut item = sample("u");
        let review = reviewed(&item);
        item.updated_at = review.at + Duration::seconds(1);
        assert_eq!(review.lapsed(&item, today()), Some("it was updated"));
    }
}
