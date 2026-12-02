//! The title modules, each behind its feature, in parts of at most 250 (`titles/list<n>.rs`).
//!
//! `tools/gen_title_registry.py` writes this file and the parts from the folders. Do not edit them.

use nxtitle::Title;

mod list0;
mod list1;

/// The title modules, each behind its feature.
pub(crate) fn all() -> Vec<&'static dyn Title> {
    #[allow(unused_mut)]
    let mut v = list0::all();
    v.extend(list1::all());
    v
}
