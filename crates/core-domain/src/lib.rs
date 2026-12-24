//! Pure domain types. Callers supply IDs and UTC timestamps (Unix milliseconds).

mod attachment;
mod error;
mod graph;
mod ids;
mod model;
mod state;

pub use attachment::*;
pub use error::{AppError, AppResult};
pub use graph::{would_create_cycle, would_create_cycle_from_pairs};
pub use ids::*;
pub use model::*;
pub use state::*;
