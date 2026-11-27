//! Bridge from confirmed false hits to the cache immune system.

use std::sync::Arc;

use crate::server::AppState;

/// Learn from a confirmed false hit between two templates.
pub fn learn(_st: &Arc<AppState>, _tenant: &str, _query_template: &str, _cached_template: &str) {}
