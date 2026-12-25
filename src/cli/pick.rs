//! Lets someone choose what goes.
use crate::{
    advice::{Advice, Judge},
    index::Listing,
    weigh::Weights,
};
use std::io;

/// What someone chose, and what is known about how much that gives back. `None` when they would
/// rather keep everything.
pub fn choose(
    listing: &Listing,
    judge: &Judge,
    advice: &[Advice],
    weights: Weights,
    chosen: Vec<usize>,
) -> io::Result<Option<(Vec<usize>, Weights)>> {
    let _ = (listing, judge, advice);
    let question = format!(
        "Move {} things to the Trash? That gives back {}.",
        chosen.len(),
        crate::text::bytes(weights.back(|i| chosen.contains(&i)))
    );
    Ok(super::print::agreed(&question)?.then_some((chosen, weights)))
}
